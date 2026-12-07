//! The engine (once per loaded image) and each thread's JS context, with the hooks every runtime
//! shares: the GC's roots, the job queue, the interrupt that stops a runtime past its budget, the
//! heap limits, rejected promises and module loading. SpiderMonkey has one context a thread; a
//! [`Runtime`](crate::Runtime) is a realm (a global of its own) in it.

use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    ptr::{self, NonNull},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, PoisonError,
    },
};

use mozjs::{
    glue::{CreateJobQueue, DeleteJobQueue, JobQueueTraps, RustJobQueue},
    jsapi::{self, GCReason, JSContext, JSGCParamKey, JSGCStatus, JSObject, JSTracer, Value as Raw},
    rooted,
    rust::{JSEngine, Runtime as MozRuntime},
};

use crate::{root, runtime::State};

/// The stack JS may take below where it's entered. The game's render thread has a 1 MB stack and
/// little of it to spare under the engine cycle.
const STACK: usize = 320 * 1024;

/// The most the thread's JS heap may take before an allocation fails with "out of memory".
/// Each runtime's own limit, which stops it more gently, comes well before.
const HARD_LIMIT: u32 = 512 << 20;

/// The GC's settings for many small heaps in one process per client.
const GC_TUNING: [(JSGCParamKey, u32); 5] = [
    (JSGCParamKey::JSGC_MAX_NURSERY_BYTES, 4 << 20),
    (JSGCParamKey::JSGC_ALLOCATION_THRESHOLD, 8),
    (JSGCParamKey::JSGC_MALLOC_THRESHOLD_BASE, 16),
    (JSGCParamKey::JSGC_HIGH_FREQUENCY_SMALL_HEAP_GROWTH, 150),
    (JSGCParamKey::JSGC_MIN_EMPTY_CHUNK_COUNT, 0),
];

/// The engine, made once per loaded image and shut down before the image is left behind.
struct Engine(JSEngine);

// SAFETY: made and dropped on the thread `init` and `shutdown` run on (the game's render thread);
// only its handle, an atomic count, is used elsewhere.
unsafe impl Send for Engine {}

static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);

/// A thread's context and the job queue it was given. Made after mozjs's own thread-locals, it
/// goes before them as a thread ends (they go in reverse order), which its last GC reaches.
struct Context {
    runtime: std::mem::ManuallyDrop<MozRuntime>,
    queue: *mut RustJobQueue,
}

impl Drop for Context {
    fn drop(&mut self) {
        let cx = RAW.try_with(|raw| raw.replace(ptr::null_mut())).unwrap_or(ptr::null_mut());
        // SAFETY: the context is this thread's and alive; its hooks go before its last GC, then
        // it, then the queue it used.
        unsafe {
            if !cx.is_null() {
                jsapi::JS_RemoveExtraGCRootsTracer(cx, Some(root::trace), ptr::null_mut());
                jsapi::JS_SetGCCallback(cx, None, ptr::null_mut());
            }
            std::mem::ManuallyDrop::drop(&mut self.runtime);
            DeleteJobQueue(self.queue);
        }
    }
}

thread_local! {
    static CONTEXT: RefCell<Option<Context>> = const { RefCell::new(None) };
    /// The runtimes entered on this thread, innermost last.
    static CURRENT: RefCell<Vec<Rc<State>>> = const { RefCell::new(Vec::new()) };
    static RAW: Cell<*mut JSContext> = const { Cell::new(ptr::null_mut()) };
    static GC_BEGAN: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
    static LONG_GCS: RefCell<Vec<(std::time::Duration, String)>> = const { RefCell::new(Vec::new()) };
}

/// Starts the engine (once per loaded image).
pub fn init() {
    let mut engine = ENGINE.lock().unwrap_or_else(PoisonError::into_inner);
    if engine.is_none() {
        *engine = Some(Engine(JSEngine::init().expect("SpiderMonkey starts")));
        // A process (the host's tests) that ends with the engine up crashes in SpiderMonkey's
        // static destructors: shut it down first, once every context has gone with its thread.
        #[cfg(not(windows))]
        {
            extern "C" fn at_exit() {
                let mut engine = ENGINE.lock().unwrap_or_else(PoisonError::into_inner);
                if engine.as_ref().is_some_and(|engine| engine.0.can_shutdown()) {
                    engine.take();
                }
            }
            extern "C" {
                fn atexit(f: extern "C" fn()) -> i32;
            }
            // SAFETY: registers a plain function; it runs before the destructors registered earlier.
            unsafe { atexit(at_exit) };
        }
    }
}

/// Ends this thread's context and the engine, for an image about to be left behind. Every
/// runtime must be gone.
pub fn shutdown() {
    end_thread();
    ENGINE.lock().unwrap_or_else(PoisonError::into_inner).take();
}

/// Ends this thread's context.
fn end_thread() {
    let context = CONTEXT.with_borrow_mut(Option::take);
    drop(context);
}

/// This thread's context, made the first time.
pub(crate) fn raw() -> *mut JSContext {
    let cx = RAW.get();
    if !cx.is_null() {
        return cx;
    }
    init();
    let engine = ENGINE.lock().unwrap_or_else(PoisonError::into_inner).as_ref().expect("the engine").0.handle();
    let mut runtime = MozRuntime::new(engine);
    // mozjs's roots for its own rooted vectors: touched now, so they outlive this thread's context.
    drop(mozjs::gc::RootedTraceableBox::new(mozjs::jsapi::Heap::<Raw>::default()));
    // SAFETY: the context was just made on this thread.
    let (cx, queue) = unsafe {
        let cx = runtime.cx().raw_cx();
        jsapi::JS_SetNativeStackQuota(cx, STACK, STACK - 10 * 1024, STACK - 10 * 1024 - 100 * 1024);
        jsapi::JS_SetGCParameter(cx, JSGCParamKey::JSGC_MAX_BYTES, HARD_LIMIT);
        // Scripts keep little: collect sooner and keep less spare than SpiderMonkey's defaults,
        // sized for a browser (a 16 MB+ nursery, 27 MB of a zone before its first GC, heaps
        // tripling between GCs, an empty chunk kept).
        for (key, value) in GC_TUNING {
            jsapi::JS_SetGCParameter(cx, key, value);
        }
        jsapi::JS_AddExtraGCRootsTracer(cx, Some(root::trace), ptr::null_mut());
        jsapi::JS_AddInterruptCallback(cx, Some(interrupt));
        jsapi::JS::SetOutOfMemoryCallback(cx, Some(out_of_memory), ptr::null_mut());
        jsapi::JS_SetGCCallback(cx, Some(collected), ptr::null_mut());
        jsapi::JS::SetPromiseRejectionTrackerCallback(cx, Some(rejection), ptr::null_mut());
        jsapi::JS::SetModuleLoadHook(jsapi::JS_GetRuntime(cx), Some(crate::module::load_hook));
        // `stack` reads as V8's does: "Error: message" and "    at f (file:line:column)" lines.
        jsapi::js::SetStackFormat(cx, jsapi::js::StackFormat::V8);
        let queue = CreateJobQueue(&TRAPS);
        jsapi::JS::SetJobQueue(cx, queue.cast());
        (cx, queue)
    };
    CONTEXT.with_borrow_mut(|context| *context = Some(Context { runtime: std::mem::ManuallyDrop::new(runtime), queue }));
    RAW.set(cx);
    cx
}

/// The context to work in: a runtime must be entered on this thread.
///
/// # Panics
///
/// With none entered: JS values are only touched from native calls and from what a
/// [`Runtime`](crate::Runtime) runs.
pub(crate) fn cx() -> *mut JSContext {
    assert!(active(), "veneer-js: no JS runtime is entered on this thread");
    RAW.get()
}

/// Whether this thread's context lives.
pub(crate) fn alive() -> bool {
    RAW.try_with(|raw| !raw.get().is_null()).unwrap_or(false)
}

/// Whether a runtime is entered on this thread.
pub(crate) fn active() -> bool {
    CURRENT.try_with(|current| !current.borrow().is_empty()).unwrap_or(false)
}

/// The runtime entered innermost.
pub(crate) fn current() -> Option<Rc<State>> {
    CURRENT.try_with(|current| current.borrow().last().cloned()).ok().flatten()
}

/// Runs `f` with `state`'s runtime entered (its realm, and its values' owner).
pub(crate) fn enter<R>(state: &Rc<State>, global: *mut JSObject, f: impl FnOnce() -> R) -> R {
    struct Leave;
    impl Drop for Leave {
        fn drop(&mut self) {
            CURRENT.with_borrow_mut(|current| current.pop());
        }
    }
    let cx = raw();
    CURRENT.with_borrow_mut(|current| current.push(state.clone()));
    let _leave = Leave;
    // SAFETY: `global` is the runtime's global, rooted by it; the realm is left as this returns.
    let _realm = jsapi::JSAutoRealm::new(cx, global);
    root::owned_by(state.id, f)
}

/// A handle another thread may stop a runtime's JS with.
#[derive(Clone)]
pub struct TerminateHandle {
    pub(crate) flag: Arc<AtomicBool>,
    pub(crate) cx: mozjs::rust::ThreadSafeJSContext,
}

impl TerminateHandle {
    /// Stops the runtime's JS at its next loop back edge or call; it stays stopped until
    /// [`Runtime::cancel_termination`](crate::Runtime::cancel_termination).
    pub fn terminate_execution(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.cx.request_interrupt_callback();
    }
}

pub(crate) fn thread_safe() -> mozjs::rust::ThreadSafeJSContext {
    raw();
    CONTEXT.with_borrow(|context| context.as_ref().expect("this thread's context").runtime.thread_safe_js_context())
}

/// Whether the runtime entered innermost is being stopped.
pub(crate) fn terminating() -> bool {
    current().is_some_and(|state| state.terminate.load(Ordering::SeqCst))
}

unsafe extern "C" fn interrupt(_: *mut JSContext) -> bool {
    !terminating()
}

unsafe extern "C" fn out_of_memory(_: *mut JSContext, _: *mut c_void) {
    if let Some(state) = current() {
        state.over_limit(HARD_LIMIT as usize);
    }
}

/// After each GC, the entered runtime's heap measured against its limit.
unsafe extern "C" fn collected(_: *mut JSContext, status: JSGCStatus, reason: GCReason, _: *mut c_void) {
    if status == JSGCStatus::JSGC_BEGIN {
        GC_BEGAN.set(Some(std::time::Instant::now()));
        return;
    }
    if let Some(began) = GC_BEGAN.take() {
        let took = began.elapsed();
        if took >= LONG_GC {
            LONG_GCS.with_borrow_mut(|long| long.push((took, format!("{reason:?}"))));
        }
    }
    if let Some(state) = current() {
        state.check_heap();
    }
}

/// A major GC this long is kept for [`take_long_gcs`].
const LONG_GC: std::time::Duration = std::time::Duration::from_millis(10);

/// The major GCs on this thread that took [`LONG_GC`] or more since last asked, with
/// SpiderMonkey's reason for each: the GC's callback can't log, so the host asks.
pub fn take_long_gcs() -> Vec<(std::time::Duration, String)> {
    LONG_GCS.with_borrow_mut(std::mem::take)
}

unsafe extern "C" fn rejection(_: *mut JSContext, _: bool, promise: jsapi::JS::HandleObject, state: jsapi::JS::PromiseRejectionHandlingState, _: *mut c_void) {
    let Some(current) = current() else { return };
    let promise = crate::Value::from_raw(mozjs::jsval::ObjectValue(*promise.ptr));
    current.track_rejection(promise, state == jsapi::JS::PromiseRejectionHandlingState::Unhandled);
}

// The job queue: SpiderMonkey keeps the microtasks, these answer its questions and drain it.
unsafe extern "C" fn host_defined_data(cx: *mut JSContext, incumbent: jsapi::JS::MutableHandle<*mut JSObject>, data: jsapi::JS::MutableHandle<*mut JSObject>) -> bool {
    *incumbent.ptr = jsapi::JS::CurrentGlobalOrNull(cx);
    *data.ptr = ptr::null_mut();
    true
}

unsafe extern "C" fn host_defined_global(_: *mut JSContext, data: jsapi::JS::MutableHandle<*mut JSObject>) -> bool {
    *data.ptr = ptr::null_mut();
    true
}

unsafe extern "C" fn run_jobs(cx: *mut JSContext) {
    drain(cx);
}

unsafe extern "C" fn trace_non_gc(_: *mut JSTracer, _: *mut Raw) {}

static TRAPS: JobQueueTraps = JobQueueTraps {
    getHostDefinedData: Some(host_defined_data),
    getHostDefinedGlobal: Some(host_defined_global),
    runJobs: Some(run_jobs),
    traceNonGCThingMicroTask: Some(trace_non_gc),
};

// MSVC returns a `JS::Value` (a class with constructors) through a hidden pointer passed before
// the arguments; mozjs's binding returns it in RAX, which handed SpiderMonkey a null context.
#[cfg(target_env = "msvc")]
extern "C" {
    #[link_name = "\u{1}?DequeueNextRegularMicroTask@JS@@YA?AVValue@1@PEAUJSContext@@@Z"]
    fn dequeue_next_regular_micro_task(ret: *mut Raw, cx: *mut JSContext) -> *mut Raw;
}

unsafe fn dequeue(cx: *mut JSContext) -> Raw {
    #[cfg(target_env = "msvc")]
    {
        let mut value = mozjs::jsval::UndefinedValue();
        dequeue_next_regular_micro_task(&mut value, cx);
        value
    }
    #[cfg(not(target_env = "msvc"))]
    {
        jsapi::JS::DequeueNextRegularMicroTask(cx)
    }
}

/// Runs the microtasks until none are left, then lets go of what `WeakRef`s kept alive for the
/// turn. Once the entered runtime is being stopped, the rest are dropped: the queue is empty
/// whenever no runtime runs, so they were all its own.
pub(crate) fn drain(cx: *mut JSContext) {
    // SAFETY: `cx` is this thread's context; each task is rooted while it runs.
    unsafe {
        while jsapi::JS::HasRegularMicroTasks(cx) {
            rooted!(in(cx) let task = dequeue(cx));
            if terminating() || !jsapi::JS::IsJSMicroTask(&*task) {
                continue;
            }
            rooted!(in(cx) let job = jsapi::JS::ToUnwrappedJSMicroTask(&*task));
            let Some(job) = NonNull::new(job.get()) else { continue };
            rooted!(in(cx) let job = job.as_ptr());
            let _realm = jsapi::JSAutoRealm::new(cx, job.get());
            if !jsapi::JS::RunJSMicroTask(cx, job.handle().into()) && !terminating() {
                // A job that throws rejects its promise; what's left pending is reported as such.
                jsapi::JS_ClearPendingException(cx);
            }
        }
        jsapi::JS::ClearKeptObjects(cx);
    }
}
