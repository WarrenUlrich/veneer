//! Rust's hold on JS values: each [`Value`](crate::Value) is a counted slot in this thread's
//! table. A major GC traces the slots as roots, updating each as it moves what it holds; a minor
//! (nursery) GC doesn't trace the embedding's roots, so every write to a slot goes through
//! SpiderMonkey's write barriers, which put a slot holding a nursery thing in the store buffer
//! (slots never move, so the buffer may point at them). A slot belongs
//! to the runtime entered when it was made, and goes when that runtime does (its holders then
//! read `undefined`): Rust left holding a script's values can't keep its realm alive.

use std::{
    cell::{Cell, RefCell, UnsafeCell},
    ffi::c_void,
};

use mozjs::{
    gc::GCMethods,
    glue::CallValueRootTracer,
    jsapi::{JSTracer, Value as Raw},
    jsval::UndefinedValue,
};

const CHUNK: usize = 256;

struct Slot {
    value: UnsafeCell<Raw>,
    refs: Cell<u32>,
    generation: Cell<u32>,
    owner: Cell<u32>,
}

impl Slot {
    fn new() -> Self {
        Self { value: UnsafeCell::new(UndefinedValue()), refs: Cell::new(0), generation: Cell::new(0), owner: Cell::new(0) }
    }
}

/// A slot and the generation it was handed out in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Root {
    index: u32,
    generation: u32,
}

#[derive(Default)]
pub(crate) struct Roots {
    /// Boxed chunks: a slot's address is a handle, and stays put as the table grows.
    chunks: RefCell<Vec<Box<[Slot]>>>,
    free: RefCell<Vec<u32>>,
}

thread_local! {
    static ROOTS: Roots = Roots::with_undefined();
    /// The runtime whose values are being made, 0 for none.
    static OWNER: Cell<u32> = const { Cell::new(0) };
}

/// Slot 0: always `undefined`, what a stale root reads and points at.
const UNDEFINED: Root = Root { index: 0, generation: 0 };

impl Roots {
    fn with_undefined() -> Self {
        let roots = Self::default();
        roots.grow();
        roots.free.borrow_mut().retain(|&index| index != 0);
        roots.slot(0).refs.set(u32::MAX);
        roots
    }

    fn grow(&self) {
        let mut chunks = self.chunks.borrow_mut();
        let base = (chunks.len() * CHUNK) as u32;
        chunks.push((0..CHUNK).map(|_| Slot::new()).collect());
        self.free.borrow_mut().extend((base..base + CHUNK as u32).rev());
    }

    fn slot(&self, index: u32) -> &Slot {
        let chunks = self.chunks.borrow();
        let slot: *const Slot = &chunks[index as usize / CHUNK][index as usize % CHUNK];
        // SAFETY: chunks are boxed and never freed while the thread lives.
        unsafe { &*slot }
    }

    fn live(&self, root: Root) -> Option<&Slot> {
        let slot = self.slot(root.index);
        (slot.generation.get() == root.generation && slot.refs.get() > 0).then_some(slot)
    }
}

/// Roots `value` for the runtime making it.
pub(crate) fn new(value: Raw) -> Root {
    ROOTS.with(|roots| {
        let index = loop {
            if let Some(index) = roots.free.borrow_mut().pop() {
                break index;
            }
            roots.grow();
        };
        let slot = roots.slot(index);
        write(slot, value);
        slot.refs.set(1);
        slot.owner.set(OWNER.get());
        Root { index, generation: slot.generation.get() }
    })
}

/// The value, `undefined` once its runtime is gone.
pub(crate) fn get(root: Root) -> Raw {
    ROOTS.with(|roots| match roots.live(root) {
        // SAFETY: as in `new`.
        Some(slot) => unsafe { *slot.value.get() },
        None => UndefinedValue(),
    })
}

/// Where the GC keeps the value up to date: a handle's address, valid while the root is held.
pub(crate) fn location(root: Root) -> *mut Raw {
    ROOTS.with(|roots| match roots.live(root) {
        Some(slot) => slot.value.get(),
        None => roots.slot(0).value.get(),
    })
}

/// Another hold on the same slot.
pub(crate) fn retain(root: Root) -> Root {
    ROOTS.with(|roots| match roots.live(root) {
        Some(slot) if root != UNDEFINED => {
            slot.refs.set(slot.refs.get() + 1);
            root
        }
        _ => UNDEFINED,
    })
}

pub(crate) fn release(root: Root) {
    if root == UNDEFINED {
        return;
    }
    // A thread going may have dropped the table first: there's nothing left to release then.
    let _ = ROOTS.try_with(|roots| {
        let Some(slot) = roots.live(root) else { return };
        slot.refs.set(slot.refs.get() - 1);
        if slot.refs.get() == 0 {
            free(roots, root.index, slot);
        }
    });
}

/// Sets a slot's value, through the GC's barriers while the thread's context lives (once it's
/// gone, nothing is left to tell).
fn write(slot: &Slot, value: Raw) {
    let location = slot.value.get();
    // SAFETY: the slot is this thread's; its address is stable, as the store buffer needs.
    unsafe {
        let previous = *location;
        *location = value;
        if crate::context::alive() {
            <Raw as GCMethods>::post_barrier(location, previous, value);
        }
    }
}

fn free(roots: &Roots, index: u32, slot: &Slot) {
    write(slot, UndefinedValue());
    slot.refs.set(0);
    slot.generation.set(slot.generation.get().wrapping_add(1));
    roots.free.borrow_mut().push(index);
}

/// Lets go of every value `owner` made that Rust still holds.
pub(crate) fn release_owner(owner: u32) {
    ROOTS.with(|roots| {
        let count = roots.chunks.borrow().len() * CHUNK;
        for index in 1..count as u32 {
            let slot = roots.slot(index);
            if slot.refs.get() > 0 && slot.owner.get() == owner {
                free(roots, index, slot);
            }
        }
    });
}

/// Runs `f` with values made along the way belonging to `owner`.
pub(crate) fn owned_by<R>(owner: u32, f: impl FnOnce() -> R) -> R {
    struct Restore(u32);
    impl Drop for Restore {
        fn drop(&mut self) {
            OWNER.set(self.0);
        }
    }
    let _restore = Restore(OWNER.replace(owner));
    f()
}

/// The GC's hook: traces every value held (`data` is unused: the table is this thread's).
pub(crate) unsafe extern "C" fn trace(tracer: *mut JSTracer, _: *mut c_void) {
    let _ = ROOTS.try_with(|roots| {
        let count = roots.chunks.borrow().len() * CHUNK;
        for index in 1..count as u32 {
            let slot = roots.slot(index);
            if slot.refs.get() > 0 {
                CallValueRootTracer(tracer, slot.value.get(), c"veneer-js value".as_ptr());
            }
        }
    });
}
