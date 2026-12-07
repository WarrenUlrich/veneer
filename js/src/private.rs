//! What the macros' generated code calls: not for hand-written code.

use mozjs::jsapi::{CallArgs, JSContext, Value as Raw};

pub use crate::{
    class::{constructor_of, enum_instance, enum_object, instance as class_instance, keyed_instance, value_instance, ClassDef, ClassMembers, EnumDef, JsLifetime, Member, Native, ThisArg},
    convert::{Args, FromArg},
    driver::spawn,
    module::{Export, ModuleDef},
};
use crate::{
    error::{self, Error, Result},
    Value,
};
pub use mozjs::jsapi::{JSContext as RawContext, Value as RawValue};

/// The arguments of a native call, rooted so they outlive it.
unsafe fn arguments(args: &CallArgs) -> Args<'static> {
    let this = Value::from_raw(args.thisv().get());
    let values = (0..args.argc_).map(|index| Value::from_raw(args.get(index).get())).collect();
    Args { this, values, next: 0 }
}

unsafe fn finish(cx: *mut JSContext, args: &CallArgs, result: Result<Value<'static>>) -> bool {
    match result {
        Ok(value) => {
            args.rval().set(value.raw());
            true
        }
        Err(error) => {
            error::throw(cx, &error);
            false
        }
    }
}

/// A native function: reads its arguments, runs `f`, returns or throws.
///
/// # Safety
///
/// SpiderMonkey's arguments to a `JSNative`.
pub unsafe fn call(cx: *mut JSContext, argc: u32, vp: *mut Raw, f: impl FnOnce(&mut Args<'static>) -> Result<Value<'static>>) -> bool {
    let args = CallArgs::from_vp(vp, argc);
    let mut arguments = arguments(&args);
    let result = crate::side::rust(|| f(&mut arguments));
    finish(cx, &args, result)
}

/// A class's getter or method: as [`call`], with the `T` `this` is.
///
/// # Safety
///
/// As [`call`].
pub unsafe fn method<T: ThisArg>(cx: *mut JSContext, argc: u32, vp: *mut Raw, f: impl FnOnce(&T, &mut Args<'static>) -> Result<Value<'static>>) -> bool {
    let args = CallArgs::from_vp(vp, argc);
    let mut arguments = arguments(&args);
    let this = arguments.this.clone();
    let result = crate::side::rust(|| T::with_this(&this, |instance| f(instance, &mut arguments)).and_then(|result| result));
    finish(cx, &args, result)
}

/// Runs `f` on the `T` an instance of class `T` wraps.
pub fn with_instance<T: ClassDef, R>(value: &Value<'_>, f: impl FnOnce(&T) -> R) -> Result<R> {
    match crate::class::unwrap::<T>(value) {
        // SAFETY: `value` roots the instance for the call, and its box doesn't move.
        Some(instance) => Ok(f(unsafe { &*std::ptr::from_ref(instance) })),
        None => Err(Error::Message(format!("this isn't a {}", T::NAME))),
    }
}

/// What every enumeration's constants have: the getters `name` and `ordinal`, and `toString()` and
/// `toJSON()` giving the name.
pub fn enum_members<T: EnumDef>() -> Vec<Member> {
    fn this<T: EnumDef>(args: &Args<'static>) -> Result<T> {
        with_instance::<T, T>(&args.this, |variant| *variant)
    }
    fn name<T: EnumDef>(args: &mut Args<'static>) -> Result<Value<'static>> {
        let variant = this::<T>(args)?;
        let name = T::VARIANTS.iter().find(|(_, other)| *other == variant).map_or("", |(name, _)| name);
        crate::IntoJs::into_js(name, &args.ctx())
    }
    unsafe extern "C" fn name_callback<T: EnumDef>(cx: *mut JSContext, argc: u32, vp: *mut Raw) -> bool {
        call(cx, argc, vp, name::<T>)
    }
    unsafe extern "C" fn ordinal<T: EnumDef>(cx: *mut JSContext, argc: u32, vp: *mut Raw) -> bool {
        call(cx, argc, vp, |args| crate::IntoJs::into_js(this::<T>(args)?.ordinal(), &args.ctx()))
    }
    vec![
        Member::getter("name", name_callback::<T>),
        Member::getter("ordinal", ordinal::<T>),
        Member::method("toString", name_callback::<T>),
        Member::method("toJSON", name_callback::<T>),
    ]
}

/// What every enumeration has: `values()`, its constants in order.
pub fn enum_statics<T: EnumDef>() -> Vec<Member> {
    unsafe extern "C" fn values<T: EnumDef>(cx: *mut JSContext, argc: u32, vp: *mut Raw) -> bool {
        call(cx, argc, vp, |args| {
            let variants = T::VARIANTS.iter().map(|(_, variant)| enum_instance(*variant)).collect::<Result<Vec<_>>>()?;
            crate::IntoJs::into_js(variants, &args.ctx())
        })
    }
    vec![Member::method("values", values::<T>)]
}

/// Gives a value class's instance its field `name`, an own data property, so the getters of the
/// same name its prototype may have don't take the read.
pub fn field<'js, V: crate::IntoJs<'js>>(object: &crate::Object<'js>, name: &str, value: V) -> Result<()> {
    let value = value.into_js(&crate::Ctx::current())?;
    crate::class::define(object, name, &value, mozjs::jsapi::JSPROP_ENUMERATE)
}

/// The `T` `value` wraps, cloned, or why it isn't one.
pub fn class_clone<T: ClassDef + Clone>(value: &Value<'_>) -> Result<T> {
    match crate::class::unwrap::<T>(value) {
        Some(instance) => Ok(instance.clone()),
        None => Err(Error::new_from_js(value.type_name(), T::NAME)),
    }
}

/// `value` with its JS lifetime made `'static`: every value lives as long as its root.
pub fn erase<'js>(value: Value<'js>) -> Value<'static> {
    // SAFETY: the lifetime only marks values; the root is what keeps it.
    unsafe { std::mem::transmute::<Value<'js>, Value<'static>>(value) }
}

/// `value` under another JS lifetime: values live as long as their root, whatever it says.
pub fn relabel<'a, 'b>(value: Value<'a>) -> Value<'b> {
    // SAFETY: as in `erase`.
    unsafe { std::mem::transmute::<Value<'a>, Value<'b>>(value) }
}
