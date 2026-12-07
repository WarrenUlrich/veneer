//! Conversions between Rust and JS values, and the argument wrappers native functions take.

use std::collections::{BTreeMap, HashMap};

use mozjs::{
    jsval::{BooleanValue, UndefinedValue},
    rooted,
};

use crate::{
    error::{Error, Result},
    context, error as errors, Array, Ctx, Object, Value,
};

/// A Rust value JS can be given.
pub trait IntoJs<'js> {
    fn into_js(self, ctx: &Ctx<'js>) -> Result<Value<'js>>;
}

/// A Rust value read from a JS one.
pub trait FromJs<'js>: Sized {
    fn from_js(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Self>;
}

impl<'js> IntoJs<'js> for Value<'js> {
    fn into_js(self, _: &Ctx<'js>) -> Result<Value<'js>> {
        Ok(self)
    }
}

impl<'js> FromJs<'js> for Value<'js> {
    fn from_js(_: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
        Ok(value)
    }
}

impl<'js, T: IntoJs<'js> + Clone> IntoJs<'js> for &T {
    fn into_js(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        self.clone().into_js(ctx)
    }
}

impl<'js> IntoJs<'js> for () {
    fn into_js(self, _: &Ctx<'js>) -> Result<Value<'js>> {
        Ok(Value::from_raw(UndefinedValue()))
    }
}

impl<'js> FromJs<'js> for () {
    fn from_js(_: &Ctx<'js>, _: Value<'js>) -> Result<Self> {
        Ok(())
    }
}

impl<'js> IntoJs<'js> for bool {
    fn into_js(self, _: &Ctx<'js>) -> Result<Value<'js>> {
        Ok(Value::from_raw(BooleanValue(self)))
    }
}

impl<'js> FromJs<'js> for bool {
    fn from_js(_: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
        value.as_bool().ok_or_else(|| Error::new_from_js(value.type_name(), "bool"))
    }
}

macro_rules! numbers {
    ($($ty:ty),*) => {$(
        impl<'js> IntoJs<'js> for $ty {
            fn into_js(self, _: &Ctx<'js>) -> Result<Value<'js>> {
                Ok(Value::from_raw(crate::value::number(self as f64)))
            }
        }

        impl<'js> FromJs<'js> for $ty {
            fn from_js(_: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
                match value.as_number() {
                    Some(number) => Ok(number as $ty),
                    None => Err(Error::new_from_js(value.type_name(), stringify!($ty))),
                }
            }
        }
    )*};
}

numbers!(i8, i16, i32, i64, isize, u8, u16, u32, u64, usize, f32, f64);

impl<'js> IntoJs<'js> for String {
    fn into_js(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        self.as_str().into_js(ctx)
    }
}

impl<'js> IntoJs<'js> for &str {
    fn into_js(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        crate::JsString::from_str(ctx.clone(), self).map(crate::JsString::into_value)
    }
}

impl<'js> FromJs<'js> for String {
    fn from_js(_: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
        match value.as_string() {
            Some(text) => text.to_string(),
            None => Err(Error::new_from_js(value.type_name(), "string")),
        }
    }
}

/// Nothing is `undefined`, as `Array.prototype.find`'s "nothing found" is.
impl<'js, T: IntoJs<'js>> IntoJs<'js> for Option<T> {
    fn into_js(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        match self {
            Some(value) => value.into_js(ctx),
            None => Ok(Value::new_undefined(ctx.clone())),
        }
    }
}

impl<'js, T: FromJs<'js>> FromJs<'js> for Option<T> {
    fn from_js(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
        if value.is_nullish() {
            Ok(None)
        } else {
            T::from_js(ctx, value).map(Some)
        }
    }
}

/// Bytes JS sees as a `Uint8Array`, copied in at once: a `Vec<u8>` is an `Array`, made a number at
/// a time, which for a big buffer (an area's terrain) takes far longer than reading it did.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(transparent)]
pub struct Bytes(pub Vec<u8>);

impl std::ops::Deref for Bytes {
    type Target = Vec<u8>;

    fn deref(&self) -> &Vec<u8> {
        &self.0
    }
}

impl<'js> IntoJs<'js> for Bytes {
    fn into_js(self, _: &Ctx<'js>) -> Result<Value<'js>> {
        let cx = context::cx();
        // SAFETY: nothing runs between making the array and filling it, and its value roots it.
        unsafe {
            let array = mozjs::jsapi::JS_NewUint8Array(cx, self.0.len());
            if array.is_null() {
                return Err(errors::take_pending(cx));
            }
            let (mut length, mut shared, mut data) = (0, false, std::ptr::null_mut());
            mozjs::glue::GetUint8ArrayLengthAndData(array, &mut length, &mut shared, &mut data);
            if !data.is_null() {
                std::ptr::copy_nonoverlapping(self.0.as_ptr(), data, self.0.len().min(length));
            }
            Ok(Value::from_raw(mozjs::jsval::ObjectValue(array)))
        }
    }
}

impl<'js> FromJs<'js> for Bytes {
    fn from_js(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
        let raw = value.raw();
        if raw.is_object() {
            // SAFETY: the caller roots the value for the call, and the data is copied out at once.
            unsafe {
                let array = mozjs::jsapi::UnwrapUint8Array(raw.to_object());
                if !array.is_null() {
                    let (mut length, mut shared, mut data) = (0, false, std::ptr::null_mut());
                    mozjs::glue::GetUint8ArrayLengthAndData(array, &mut length, &mut shared, &mut data);
                    return Ok(Bytes(match data.is_null() {
                        true => Vec::new(),
                        false => std::slice::from_raw_parts(data, length).to_vec(),
                    }));
                }
            }
        }
        Vec::<u8>::from_js(ctx, value).map(Bytes)
    }
}

impl<'js, T: IntoJs<'js>> IntoJs<'js> for Vec<T> {
    fn into_js(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        let array = Array::new(ctx.clone())?;
        for (index, item) in self.into_iter().enumerate() {
            array.define(index, item)?;
        }
        Ok(array.into_value())
    }
}

impl<'js, T: FromJs<'js>> FromJs<'js> for Vec<T> {
    fn from_js(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
        let array = Array::from_js(ctx, value)?;
        array.iter().collect()
    }
}

macro_rules! tuples {
    ($(($($name:ident $index:tt),*)),*) => {$(
        impl<'js, $($name: IntoJs<'js>),*> IntoJs<'js> for ($($name,)*) {
            fn into_js(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
                let array = Array::new(ctx.clone())?;
                $(array.define($index, self.$index)?;)*
                Ok(array.into_value())
            }
        }

        impl<'js, $($name: FromJs<'js>),*> FromJs<'js> for ($($name,)*) {
            fn from_js(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
                let array = Array::from_js(ctx, value)?;
                Ok(($(array.get::<$name>($index)?,)*))
            }
        }
    )*};
}

tuples!((A 0, B 1), (A 0, B 1, C 2), (A 0, B 1, C 2, D 3));

impl<'js, V: IntoJs<'js>> IntoJs<'js> for BTreeMap<String, V> {
    fn into_js(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        let object = Object::new(ctx.clone())?;
        for (key, value) in self {
            object.define(key, value)?;
        }
        Ok(object.into_value())
    }
}

impl<'js, V: IntoJs<'js>> IntoJs<'js> for BTreeMap<i32, V> {
    fn into_js(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        let object = Object::new(ctx.clone())?;
        for (key, value) in self {
            object.define(key.to_string(), value)?;
        }
        Ok(object.into_value())
    }
}

impl<'js, V: IntoJs<'js>, S> IntoJs<'js> for HashMap<String, V, S> {
    fn into_js(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        let object = Object::new(ctx.clone())?;
        for (key, value) in self {
            object.define(key, value)?;
        }
        Ok(object.into_value())
    }
}

impl<'js, V: FromJs<'js>> FromJs<'js> for BTreeMap<String, V> {
    fn from_js(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
        Object::from_js(ctx, value)?.props().collect()
    }
}

impl<'js, V: FromJs<'js>> FromJs<'js> for HashMap<String, V> {
    fn from_js(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
        Object::from_js(ctx, value)?.props().collect()
    }
}

/// A value converted as JS would: `Coerced<bool>` is truthiness, `Coerced<String>` is `String(value)`.
#[derive(Clone, Debug, PartialEq)]
pub struct Coerced<T>(pub T);

impl<'js> FromJs<'js> for Coerced<bool> {
    fn from_js(_: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
        // SAFETY: the value is rooted by `value`.
        Ok(Self(unsafe { mozjs::rust::ToBoolean(value.handle()) }))
    }
}

impl<'js> FromJs<'js> for Coerced<String> {
    fn from_js(_: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
        let cx = context::cx();
        // SAFETY: the value is rooted by `value`, the string while it's read.
        unsafe {
            let mut wrapped = mozjs::context::JSContext::from_ptr(std::ptr::NonNull::new(cx).expect("a context"));
            let string = crate::side::js(|| mozjs::rust::ToString(&mut wrapped, value.handle()));
            rooted!(in(cx) let string = string);
            match std::ptr::NonNull::new(string.get()) {
                Some(string) => Ok(Self(mozjs::conversions::jsstr_to_string(&wrapped, string))),
                None => Err(errors::take_pending(cx)),
            }
        }
    }
}

impl<'js> FromJs<'js> for Coerced<f64> {
    fn from_js(_: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
        let cx = context::cx();
        // SAFETY: the value is rooted by `value`.
        unsafe {
            let mut wrapped = mozjs::context::JSContext::from_ptr(std::ptr::NonNull::new(cx).expect("a context"));
            match crate::side::js(|| mozjs::rust::ToNumber(&mut wrapped, value.handle())) {
                Ok(number) => Ok(Self(number)),
                Err(()) => Err(errors::take_pending(cx)),
            }
        }
    }
}

impl<'js> FromJs<'js> for Coerced<i32> {
    fn from_js(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
        Coerced::<f64>::from_js(ctx, value).map(|number| Self(number.0 as i32))
    }
}

/// An argument that may be left out (or `undefined`).
#[derive(Clone, Debug, Default)]
pub struct Opt<T>(pub Option<T>);

/// The arguments from here on.
#[derive(Clone, Debug, Default)]
pub struct Rest<T>(pub Vec<T>);

/// The call's `this`, or what a call is given as `this`.
#[derive(Clone, Debug)]
pub struct This<T>(pub T);

/// A native function's arguments as they're read, one parameter at a time.
pub struct Args<'js> {
    pub(crate) this: Value<'js>,
    pub(crate) values: Vec<Value<'js>>,
    pub(crate) next: usize,
}

impl<'js> Args<'js> {
    pub fn ctx(&self) -> Ctx<'js> {
        Ctx::current()
    }

    /// The next parameter.
    pub fn arg<T: FromArg<'js>>(&mut self) -> Result<T> {
        T::from_arg(self)
    }

    fn take(&mut self) -> Option<Value<'js>> {
        let value = self.values.get(self.next).cloned();
        self.next += 1;
        value
    }

    fn take_or_undefined(&mut self) -> Value<'js> {
        self.take().unwrap_or_else(|| Value::new_undefined(Ctx::current()))
    }
}

/// What a native function's parameter takes from its arguments.
pub trait FromArg<'js>: Sized {
    fn from_arg(args: &mut Args<'js>) -> Result<Self>;
}

impl<'js, T: FromJs<'js>> FromArg<'js> for T {
    fn from_arg(args: &mut Args<'js>) -> Result<Self> {
        let value = args.take_or_undefined();
        T::from_js(&args.ctx(), value)
    }
}

impl<'js> FromArg<'js> for Ctx<'js> {
    fn from_arg(args: &mut Args<'js>) -> Result<Self> {
        Ok(args.ctx())
    }
}

impl<'js, T: FromJs<'js>> FromArg<'js> for Opt<T> {
    fn from_arg(args: &mut Args<'js>) -> Result<Self> {
        match args.take() {
            Some(value) if !value.is_undefined() => T::from_js(&args.ctx(), value).map(|value| Opt(Some(value))),
            _ => Ok(Opt(None)),
        }
    }
}

impl<'js, T: FromJs<'js>> FromArg<'js> for Rest<T> {
    fn from_arg(args: &mut Args<'js>) -> Result<Self> {
        let ctx = args.ctx();
        let mut values = Vec::new();
        while let Some(value) = args.take() {
            values.push(T::from_js(&ctx, value)?);
        }
        Ok(Rest(values))
    }
}

impl<'js, T: FromJs<'js>> FromArg<'js> for This<T> {
    fn from_arg(args: &mut Args<'js>) -> Result<Self> {
        T::from_js(&args.ctx(), args.this.clone()).map(This)
    }
}

/// What a call is given: a tuple of arguments, with `This(..)` first to give `this`.
pub trait IntoArgs<'js> {
    fn into_args(self, ctx: &Ctx<'js>) -> Result<(Option<Value<'js>>, Vec<Value<'js>>)>;
}

/// One element of [`IntoArgs`]: an argument, or `This(..)`.
pub trait IntoArg<'js> {
    fn push_arg(self, ctx: &Ctx<'js>, this: &mut Option<Value<'js>>, args: &mut Vec<Value<'js>>) -> Result<()>;
}

impl<'js, T: IntoJs<'js>> IntoArg<'js> for T {
    fn push_arg(self, ctx: &Ctx<'js>, _: &mut Option<Value<'js>>, args: &mut Vec<Value<'js>>) -> Result<()> {
        args.push(self.into_js(ctx)?);
        Ok(())
    }
}

impl<'js, T: IntoJs<'js>> IntoArg<'js> for This<T> {
    fn push_arg(self, ctx: &Ctx<'js>, this: &mut Option<Value<'js>>, _: &mut Vec<Value<'js>>) -> Result<()> {
        *this = Some(self.0.into_js(ctx)?);
        Ok(())
    }
}

macro_rules! into_args {
    ($(($($name:ident $index:tt),*)),*) => {$(
        impl<'js, $($name: IntoArg<'js>),*> IntoArgs<'js> for ($($name,)*) {
            #[allow(unused_variables, unused_mut)]
            fn into_args(self, ctx: &Ctx<'js>) -> Result<(Option<Value<'js>>, Vec<Value<'js>>)> {
                let (mut this, mut args) = (None, Vec::new());
                $(self.$index.push_arg(ctx, &mut this, &mut args)?;)*
                Ok((this, args))
            }
        }
    )*};
}

into_args!((), (A 0), (A 0, B 1), (A 0, B 1, C 2), (A 0, B 1, C 2, D 3));

/// What a closure JS calls may give: a value, or a `Result` of one.
pub trait IntoJsResult<'js> {
    fn into_js_result(self, ctx: &Ctx<'js>) -> Result<Value<'js>>;
}

impl<'js, T: IntoJs<'js>> IntoJsResult<'js> for T {
    fn into_js_result(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        self.into_js(ctx)
    }
}

impl<'js, T: IntoJs<'js>> IntoJsResult<'js> for Result<T> {
    fn into_js_result(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        self?.into_js(ctx)
    }
}

/// A Rust closure JS can call, its parameters read as a native function's are.
pub trait IntoJsFunc<'js, P> {
    fn call(&self, args: &mut Args<'js>) -> Result<Value<'js>>;
}

macro_rules! closures {
    ($(($($name:ident),*)),*) => {$(
        impl<'js, F, R, $($name),*> IntoJsFunc<'js, ($($name,)*)> for F
        where
            F: Fn($($name),*) -> R,
            R: IntoJsResult<'js>,
            $($name: FromArg<'js>,)*
        {
            #[allow(unused_variables, non_snake_case)]
            fn call(&self, args: &mut Args<'js>) -> Result<Value<'js>> {
                $(let $name = args.arg::<$name>()?;)*
                let ctx = args.ctx();
                (self)($($name),*).into_js_result(&ctx)
            }
        }
    )*};
}

closures!((), (A), (A, B), (A, B, C));
