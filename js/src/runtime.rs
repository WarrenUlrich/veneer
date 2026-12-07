//! A JS runtime: a realm of its own (a global, its API and modules) in the thread's SpiderMonkey
//! context, which every runtime on the thread shares, with its run's sources as ES modules.
//!
//! Module names, for an API named `app` ([`RuntimeOptions::api`]): `app` is the index the host
//! gives, `app/<name>` a namespace or one of the host's own modules (`app:<name>` in stack traces),
//! anything else one of the sources or a file under the runtime's root (`script:/<path>`). A name
//! starting `./`, `../` or `/` is relative to the module importing it, and none reaches above its
//! root (the host's `app/ui/core` imports `app/elements` as `../elements`). A `.json` file is
//! imported `with { type: "json" }`. A `.ts` or `.tsx` file is TypeScript ([`typescript`]), which
//! may be imported as TypeScript's own resolution allows: `./util.ts`, `./util` or `./util.js`.
//! TypeScript's legacy decorators import their helper, which every runtime serves.

use std::{
    any::TypeId,
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
    ptr,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc,
    },
};

use mozjs::{
    jsapi::{self, OnNewGlobalHookOption},
    jsval::{ObjectValue, UndefinedValue},
    rooted,
    rust::{RealmOptions, SIMPLE_GLOBAL_CLASS},
};

use crate::{
    class::ClosureFn,
    context::{self, TerminateHandle},
    driver, module, root,
    value::{describe, Promise, PromiseState},
    Ctx, Value,
};

pub use crate::context::{init, shutdown};

/// What a runtime holds.
pub struct RuntimeOptions {
    /// The API's module name: `app` for `import { Player } from "app"`, its namespaces
    /// `app/<name>`, and TSX's runtime `app/ui/jsx-runtime`.
    pub api: &'static str,
    /// The host's name for it: whose its UI's elements are, say.
    pub name: String,
    /// The API: each namespace's name and exports.
    pub namespaces: Vec<module::Namespace>,
    /// Modules as source by name: the API's index (`app`), the host's own (`app/<name>`) and the
    /// run's.
    pub sources: Vec<(String, String)>,
    /// The folder other modules are read from, `script:/a/b.js` being `<root>/a/b.js`.
    pub root: Option<PathBuf>,
    /// The most bytes its realm may take (its zone: objects, what they allocated, JIT code).
    pub heap_limit: usize,
}

/// What's called as a runtime passes its heap limit: `(used, limit)`, giving the new limit.
type NearHeapLimit = Box<dyn FnMut(usize, usize) -> usize>;

/// What a runtime keeps beside its global: what the context's hooks and the API's plumbing find
/// through the runtime entered.
pub(crate) struct State {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) loader: module::Loader,
    /// The API's futures still to settle.
    pub(crate) pending: driver::Pending,
    /// Each class's prototype.
    pub(crate) prototypes: RefCell<HashMap<TypeId, Value<'static>>>,
    /// Each enumeration's variants made, by type and ordinal.
    pub(crate) enums: RefCell<HashMap<(TypeId, u32), Value<'static>>>,
    /// Each keyed class's objects handed out, held weakly by key.
    pub(crate) handles: RefCell<HashMap<TypeId, Box<dyn std::any::Any>>>,
    /// `WeakRef` and its `deref`, once the handles need them.
    pub(crate) weak_refs: RefCell<Option<(crate::Function<'static>, crate::Function<'static>)>>,
    /// The closures behind `Function::new`, dropped with the runtime.
    pub(crate) closures: RefCell<Vec<Box<ClosureFn>>>,
    /// Set to stop its JS; checked by the context's interrupt.
    pub(crate) terminate: Arc<AtomicBool>,
    pub(crate) heap_limit: Cell<usize>,
    /// Its global's zone, where its memory is counted.
    zone: Cell<*mut jsapi::JS::Zone>,
    near_heap_limit: RefCell<Option<NearHeapLimit>>,
    /// Promises rejected with no handler yet.
    rejected: RefCell<Vec<Value<'static>>>,
}

impl State {
    /// The heap took `used` bytes, past the limit: the runtime's callback stops it and gives the
    /// limit from now on.
    pub(crate) fn over_limit(&self, used: usize) {
        let Ok(mut callback) = self.near_heap_limit.try_borrow_mut() else { return };
        match callback.as_mut() {
            Some(callback) => self.heap_limit.set(callback(used, self.heap_limit.get())),
            None => self.heap_limit.set(usize::MAX),
        }
    }

    /// Its realm's memory (its zone's GC things, what they allocated, their JIT code) against its
    /// limit.
    pub(crate) fn check_heap(&self) {
        let zone = self.zone.get();
        if zone.is_null() {
            return;
        }
        // SAFETY: the zone is the runtime's, alive while it is.
        let used = unsafe { jsapi::js::GetMemoryUsageForZone(zone) };
        if used > self.heap_limit.get() {
            self.over_limit(used);
        }
    }

    pub(crate) fn track_rejection(&self, promise: Value<'static>, unhandled: bool) {
        let mut rejected = self.rejected.borrow_mut();
        if unhandled {
            rejected.push(promise);
        } else {
            let id = promise.raw().asBits_;
            rejected.retain(|other| other.raw().asBits_ != id);
        }
    }
}

static NEXT_ID: AtomicU32 = AtomicU32::new(1);

pub struct Runtime {
    state: Rc<State>,
    global: Value<'static>,
    /// The main module's evaluation, a promise, until it's settled.
    evaluation: Option<Value<'static>>,
    /// Errors the poll found (promises rejected with no handler), not yet taken.
    uncaught: Vec<String>,
}

impl Runtime {
    pub fn new(options: RuntimeOptions) -> Result<Self, String> {
        let cx = context::raw();
        let state = Rc::new(State {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            name: options.name.clone(),
            loader: module::Loader::new(&options),
            pending: driver::Pending::default(),
            prototypes: RefCell::default(),
            enums: RefCell::default(),
            handles: RefCell::default(),
            weak_refs: RefCell::default(),
            closures: RefCell::default(),
            terminate: Arc::default(),
            heap_limit: Cell::new(options.heap_limit),
            zone: Cell::new(ptr::null_mut()),
            near_heap_limit: RefCell::new(None),
            rejected: RefCell::default(),
        });
        // SAFETY: the context is this thread's; the global is rooted at once (owned by no runtime,
        // so it's only let go with the runtime).
        let global = unsafe {
            let realm = RealmOptions::default();
            rooted!(in(cx) let global = jsapi::JS_NewGlobalObject(cx, &SIMPLE_GLOBAL_CLASS, ptr::null_mut(), OnNewGlobalHookOption::FireOnNewGlobalHook, &*realm));
            if global.get().is_null() {
                return Err("couldn't make a global".to_owned());
            }
            state.zone.set(jsapi::JS::GetObjectZone(global.get()));
            root::owned_by(0, || Value::from_raw(ObjectValue(global.get())))
        };
        let runtime = Self { state, global, evaluation: None, uncaught: Vec::new() };
        runtime.enter(|| {
            // SAFETY: entered in its realm.
            if unsafe { !jsapi::JS::InitRealmStandardClasses(cx) } {
                return Err("couldn't set up the standard classes".to_owned());
            }
            module::install(&options.namespaces).map_err(|error| error.to_string())
        })?;
        Ok(runtime)
    }

    fn enter<R>(&self, f: impl FnOnce() -> R) -> R {
        enter(&self.state, &self.global, f)
    }

    /// A runtime with `namespaces` and `code` evaluated as its main module, which may import
    /// `app/<name>`: for tests.
    pub fn evaluated(namespaces: Vec<module::Namespace>, code: &str) -> Result<Self, String> {
        let mut runtime = Self::new(RuntimeOptions { api: "app", name: "test".to_owned(), namespaces, sources: Vec::new(), root: None, heap_limit: 64 << 20 })?;
        runtime.evaluate("test", code)?;
        Ok(runtime)
    }

    /// Loads `code` as the module `name`, its imports first, and runs it up to its first await.
    pub fn evaluate(&mut self, name: &str, code: &str) -> Result<(), String> {
        let evaluation = self.enter(|| module::evaluate(&self.state.loader, name, code))?;
        self.evaluation = Some(evaluation);
        self.poll()
    }

    /// Runs `f` with this runtime's realm entered.
    pub fn with<R>(&mut self, f: impl FnOnce(Ctx<'_>) -> R) -> R {
        self.enter(|| f(Ctx::current()))
    }

    /// Polls the API's futures, runs the microtasks, and checks the module's evaluation, which
    /// fails once if it throws. Promises rejected with no handler wait in [`Self::take_uncaught`].
    pub fn poll(&mut self) -> Result<(), String> {
        let (state, evaluation) = (&self.state, &mut self.evaluation);
        let (result, uncaught) = enter(state, &self.global, || {
            driver::poll(state);
            context::drain(context::raw());
            state.check_heap();
            // The main module's rejection is its own error, not an uncaught one.
            let main = evaluation.as_ref().map(|evaluation| evaluation.raw().asBits_);
            let mut result = Ok(());
            if let Some(promise) = evaluation.clone().and_then(Value::into_promise) {
                match promise.state() {
                    PromiseState::Pending => {}
                    PromiseState::Resolved => *evaluation = None,
                    PromiseState::Rejected => {
                        *evaluation = None;
                        result = Err(rejection(&promise));
                    }
                }
            }
            let rejected = std::mem::take(&mut *state.rejected.borrow_mut());
            let uncaught: Vec<String> = rejected.into_iter().filter(|promise| Some(promise.raw().asBits_) != main).filter_map(Value::into_promise).map(|promise| rejection(&promise)).collect();
            (result, uncaught)
        });
        self.uncaught.extend(uncaught);
        result
    }

    /// The files its modules were read from, in the order they were.
    pub fn files(&self) -> Vec<PathBuf> {
        self.state.loader.read.borrow().clone()
    }

    /// Errors the poll found since last asked.
    pub fn take_uncaught(&mut self) -> Vec<String> {
        std::mem::take(&mut self.uncaught)
    }

    /// A handle another thread may stop the running JS with.
    pub fn terminate_handle(&mut self) -> TerminateHandle {
        TerminateHandle { flag: self.state.terminate.clone(), cx: context::thread_safe() }
    }

    /// Lets JS run again after a termination.
    pub fn cancel_termination(&mut self) {
        self.state.terminate.store(false, Ordering::SeqCst);
    }

    /// Calls `f(used, limit)` once its realm passes its limit (seen after a GC or a poll, or at
    /// the thread's hard limit); `f` gives the new limit.
    pub fn on_near_heap_limit(&mut self, f: impl FnMut(usize, usize) -> usize + 'static) {
        *self.state.near_heap_limit.borrow_mut() = Some(Box::new(f));
    }
}

/// Runs `f` with the runtime entered; once the outermost entry ends, the microtasks queued have run.
fn enter<R>(state: &Rc<State>, global: &Value<'static>, f: impl FnOnce() -> R) -> R {
    let outermost = context::current().is_none();
    context::enter(state, global.raw().to_object(), || {
        let result = f();
        if outermost {
            context::drain(context::raw());
        }
        result
    })
}

/// A rejected promise's reason, described.
fn rejection(promise: &Promise<'_>) -> String {
    let ctx = Ctx::current();
    let _ = promise.result::<Value>();
    describe(&ctx.catch())
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.evaluation = None;
        driver::clear(&self.state);
        self.state.prototypes.borrow_mut().clear();
        self.state.enums.borrow_mut().clear();
        self.state.loader.clear();
        self.state.rejected.borrow_mut().clear();
        // What Rust still holds of it (in class instances, say) lets go too, so the realm can go.
        root::release_owner(self.state.id);
        let cx = context::raw();
        // SAFETY: the global is still rooted; its zone is collected once nothing holds it.
        unsafe {
            let zone = jsapi::JS::GetObjectZone(self.global.raw().to_object());
            self.global = Value::from_raw(UndefinedValue());
            jsapi::JS::PrepareZoneForGC(cx, zone);
            jsapi::JS::NonIncrementalGC(cx, jsapi::JS::GCOptions::Normal, jsapi::GCReason::API);
        }
        self.state.closures.borrow_mut().clear();
    }
}
