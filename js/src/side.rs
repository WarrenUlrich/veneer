//! Which side of the binding this thread is on, JS or Rust, for budgets that count JS's time only.
//!
//! A native call, and the polling of an API future, is Rust; a call back into JS from there is
//! JS again. The host's hook hears each switch.

use std::{
    cell::Cell,
    sync::OnceLock,
};

thread_local! {
    static NATIVE: Cell<bool> = const { Cell::new(false) };
}

static HOOK: OnceLock<fn(bool)> = OnceLock::new();

/// Sets the function told `true` as this thread goes into Rust from JS, and `false` as it goes
/// back. Once per image.
pub fn set_hook(hook: fn(bool)) {
    let _ = HOOK.set(hook);
}

fn run<R>(native: bool, f: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            if NATIVE.replace(self.0) != self.0 {
                if let Some(hook) = HOOK.get() {
                    hook(self.0);
                }
            }
        }
    }
    let before = NATIVE.replace(native);
    let _restore = Restore(before);
    if before != native {
        if let Some(hook) = HOOK.get() {
            hook(native);
        }
    }
    f()
}

/// Runs `f` as Rust: a native call's body, an API future's poll.
pub(crate) fn rust<R>(f: impl FnOnce() -> R) -> R {
    run(true, f)
}

/// Runs `f` as JS: a call into JS from Rust.
pub(crate) fn js<R>(f: impl FnOnce() -> R) -> R {
    run(false, f)
}
