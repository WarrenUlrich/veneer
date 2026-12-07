//! A binding layer over SpiderMonkey, through mozjs.
//!
//! A game's API is written in an rquickjs-shaped subset: [`Ctx`], [`Value`], [`Object`],
//! [`Function`], [`IntoJs`]/[`FromJs`], and the attributes [`module`], [`function`], [`class`] and
//! [`methods`]. This crate is that subset over SpiderMonkey. Every value is a root the GC
//! traces, so it outlives the call it came from and may be kept across an `await`; a [`Ctx`] is
//! whatever runtime is entered on this thread (a native call's, or the one a [`Runtime`] enters
//! to evaluate, call and poll). A thread has one SpiderMonkey context; each runtime is a realm in
//! it.
//!
//! An `async` API function returns a promise its future settles: the future is polled when it's
//! made, then each time the runtime is polled (once a frame, say), with the runtime entered, so it
//! may call JS between its awaits.

// The macros name this crate `js`, as the crates using it call it.
extern crate self as js;

mod class;
mod context;
mod driver;
mod error;
mod module;
mod root;
mod runtime;
mod stack;
mod typescript;
mod value;

/// Which side of the binding a thread is on, for budgets that count JS's time.
pub mod side;

#[doc(hidden)]
pub mod private;

/// Conversions, and the argument wrappers native functions take.
pub mod convert;

pub use mozjs;
pub use veneer_js_macros::{class, enumeration, export, function, methods, module, union, FromJs, IntoJs};

pub use class::{Class, ClassDef, ClassMembers, EnumDef, Exported, JsLifetime, Keyed, Member, ThisArg};
pub use context::{take_long_gcs, TerminateHandle};
pub use convert::{Bytes, Coerced, FromJs, IntoArgs, IntoJs};
pub use error::{Error, Result};
pub use module::{namespace, Export, ModuleDef, Namespace};
pub use runtime::{init, shutdown, Runtime, RuntimeOptions};
pub use value::{Array, Ctx, Exception, Function, JsString, MaybePromise, Object, Promise, PromiseState, Value};

/// A native function's argument wrappers.
pub mod function {
    pub use crate::convert::{Opt, Rest, This};
}

/// Promises' states, and values that may be one.
pub mod promise {
    pub use crate::value::{MaybePromise, PromiseState};
}
