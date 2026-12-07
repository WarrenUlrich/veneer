//! JS values as Rust holds them: each a root ([`root`](crate::root)), so it outlives the call it
//! came from and the GC moving what it points at.

use std::{
    future::{poll_fn, Future},
    marker::PhantomData,
    ops::Deref,
    ptr::NonNull,
    task::Poll,
};

use mozjs::{
    jsapi::{self, ESClass, JSContext, JSObject, PropertyKey, Value as Raw},
    jsval::{BooleanValue, DoubleValue, Int32Value, NullValue, ObjectValue, StringValue, UndefinedValue},
    rooted,
    rust::{transform_str_to_source_text, CompileOptionsWrapper, HandleValue, MutableHandleValue},
};

use crate::{
    context,
    error::{self, Error, Result},
    root::{self, Root},
    FromJs, IntoArgs, IntoJs,
};

/// The JS context: the runtime entered on this thread. `'js` only ties values to it.
#[derive(Clone)]
pub struct Ctx<'js> {
    _js: PhantomData<fn(&'js ()) -> &'js ()>,
}

impl<'js> Ctx<'js> {
    /// The context of the runtime entered on this thread.
    pub fn current() -> Self {
        Self { _js: PhantomData }
    }

    /// The host's name for the runtime entered ([`crate::RuntimeOptions::name`]).
    pub fn runtime_name(&self) -> String {
        context::current().map(|state| state.name.clone()).unwrap_or_default()
    }

    /// The global object.
    pub fn globals(&self) -> Object<'js> {
        let cx = context::cx();
        // SAFETY: a runtime's realm is entered, so there's a current global.
        let global = unsafe { jsapi::JS::CurrentGlobalOrNull(cx) };
        Object(Value::from_raw(ObjectValue(global)))
    }

    /// Runs `source` as a script and converts what it gives.
    pub fn eval<T: FromJs<'js>, S: Into<String>>(&self, source: S) -> Result<T> {
        let source = source.into();
        let cx = context::cx();
        // SAFETY: the context is this thread's, in the runtime's realm; the result is rooted.
        let value = unsafe {
            let wrapped = mozjs::context::JSContext::from_ptr(NonNull::new(cx).expect("a context"));
            let options = CompileOptionsWrapper::new(&wrapped, c"eval".to_owned(), 1);
            let mut text = transform_str_to_source_text(&source);
            rooted!(in(cx) let mut rval = UndefinedValue());
            let ok = crate::side::js(|| jsapi::JS::Evaluate2(cx, options.ptr, &mut text, rval.handle_mut().into()));
            if !ok {
                return Err(error::take_pending(cx));
            }
            Value::from_raw(rval.get())
        };
        T::from_js(self, value)
    }

    /// Takes the value thrown last, `undefined` when none waits.
    pub fn catch(&self) -> Value<'js> {
        crate::private::relabel(error::take_thrown().unwrap_or_else(|| Value::from_raw(UndefinedValue())))
    }

    /// Throws `value`: the error to return from the native call.
    pub fn throw(&self, value: Value<'js>) -> Error {
        error::set_thrown(crate::private::erase(value));
        Error::Exception
    }

    /// `JSON.stringify(value)`; `None` for what JSON has no text for (`undefined`, functions).
    pub fn json_stringify<V: IntoJs<'js>>(&self, value: V) -> Result<Option<JsString<'js>>> {
        let value = value.into_js(self)?;
        let stringify: Function = self.globals().get::<_, Object>("JSON")?.get("stringify")?;
        let text: Value = stringify.call((value,))?;
        Ok(text.into_string())
    }

    /// `JSON.parse(text)`.
    pub fn json_parse<S: AsRef<str>>(&self, text: S) -> Result<Value<'js>> {
        let parse: Function = self.globals().get::<_, Object>("JSON")?.get("parse")?;
        parse.call((text.as_ref(),))
    }
}

/// Any JS value.
pub struct Value<'js> {
    root: Root,
    _js: PhantomData<fn(&'js ()) -> &'js ()>,
}

impl Clone for Value<'_> {
    fn clone(&self) -> Self {
        Self { root: root::retain(self.root), _js: PhantomData }
    }
}

impl Drop for Value<'_> {
    fn drop(&mut self) {
        root::release(self.root);
    }
}

impl std::fmt::Debug for Value<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Value({})", self.type_name())
    }
}

impl<'js> Value<'js> {
    /// Roots `raw`.
    pub fn from_raw(raw: Raw) -> Self {
        Self { root: root::new(raw), _js: PhantomData }
    }

    /// The value now (the GC may move what it points at: root it before the next allocation).
    pub fn raw(&self) -> Raw {
        root::get(self.root)
    }

    /// A handle to it, valid while the value is held.
    pub fn handle(&self) -> HandleValue<'_> {
        // SAFETY: the location is a root's, traced and updated by the GC while `self` holds it.
        unsafe { HandleValue::from_marked_location(root::location(self.root)) }
    }

    pub fn new_undefined(_: Ctx<'js>) -> Self {
        Self::from_raw(UndefinedValue())
    }

    pub fn new_null(_: Ctx<'js>) -> Self {
        Self::from_raw(NullValue())
    }

    pub fn new_bool(_: Ctx<'js>, value: bool) -> Self {
        Self::from_raw(BooleanValue(value))
    }

    pub fn new_int(_: Ctx<'js>, value: i32) -> Self {
        Self::from_raw(Int32Value(value))
    }

    pub fn new_number(_: Ctx<'js>, value: f64) -> Self {
        Self::from_raw(number(value))
    }

    pub fn new_float(ctx: Ctx<'js>, value: f64) -> Self {
        Self::new_number(ctx, value)
    }

    pub fn is_undefined(&self) -> bool {
        self.raw().is_undefined()
    }

    pub fn is_null(&self) -> bool {
        self.raw().is_null()
    }

    pub fn is_bool(&self) -> bool {
        self.raw().is_boolean()
    }

    pub fn is_number(&self) -> bool {
        self.raw().is_number()
    }

    pub fn is_string(&self) -> bool {
        self.raw().is_string()
    }

    pub fn is_symbol(&self) -> bool {
        self.raw().is_symbol()
    }

    pub fn is_object(&self) -> bool {
        self.raw().is_object()
    }

    pub fn is_array(&self) -> bool {
        self.class() == Some(ESClass::Array)
    }

    pub fn is_function(&self) -> bool {
        let value = self.raw();
        // SAFETY: an object the root holds.
        value.is_object() && unsafe { jsapi::JS_ObjectIsFunction(value.to_object()) }
    }

    pub fn is_promise(&self) -> bool {
        self.class() == Some(ESClass::Promise)
    }

    pub fn is_error(&self) -> bool {
        self.class() == Some(ESClass::Error)
    }

    /// The built-in class of an object (array, promise, error…), seen through proxies.
    fn class(&self) -> Option<ESClass> {
        if !self.is_object() || !context::active() {
            return None;
        }
        let cx = context::cx();
        // SAFETY: the object is rooted for the call.
        unsafe {
            rooted!(in(cx) let object = self.raw().to_object());
            let mut class = ESClass::Other;
            jsapi::JS::GetBuiltinClass(cx, object.handle().into(), &mut class).then_some(class)
        }
    }

    /// `undefined` or `null`.
    pub fn is_nullish(&self) -> bool {
        self.raw().is_null_or_undefined()
    }

    pub fn as_bool(&self) -> Option<bool> {
        let value = self.raw();
        value.is_boolean().then(|| value.to_boolean())
    }

    /// The number, when it's one.
    pub fn as_number(&self) -> Option<f64> {
        let value = self.raw();
        value.is_number().then(|| value.to_number())
    }

    /// The number, when it's a whole one in `i32`'s range.
    pub fn as_int(&self) -> Option<i32> {
        let value = self.raw();
        if value.is_int32() {
            return Some(value.to_int32());
        }
        let number = self.as_number()?;
        (number.fract() == 0.0 && number >= i32::MIN as f64 && number <= i32::MAX as f64).then_some(number as i32)
    }

    pub fn as_float(&self) -> Option<f64> {
        self.as_number()
    }

    pub fn as_string(&self) -> Option<&JsString<'js>> {
        self.is_string().then(|| self.cast())
    }

    pub fn as_object(&self) -> Option<&Object<'js>> {
        self.is_object().then(|| self.cast())
    }

    pub fn as_function(&self) -> Option<&Function<'js>> {
        self.is_function().then(|| self.cast())
    }

    pub fn as_array(&self) -> Option<&Array<'js>> {
        self.is_array().then(|| self.cast())
    }

    pub fn as_promise(&self) -> Option<&Promise<'js>> {
        self.is_promise().then(|| self.cast())
    }

    pub fn into_object(self) -> Option<Object<'js>> {
        self.is_object().then_some(Object(self))
    }

    pub fn into_function(self) -> Option<Function<'js>> {
        self.is_function().then_some(Function(Object(self)))
    }

    pub fn into_array(self) -> Option<Array<'js>> {
        self.is_array().then_some(Array(Object(self)))
    }

    pub fn into_promise(self) -> Option<Promise<'js>> {
        self.is_promise().then_some(Promise(Object(self)))
    }

    pub fn into_string(self) -> Option<JsString<'js>> {
        self.is_string().then_some(JsString(self))
    }

    /// Converts the value.
    pub fn get<T: FromJs<'js>>(&self) -> Result<T> {
        T::from_js(&Ctx::current(), self.clone())
    }

    /// Its type, as conversion errors name it.
    pub fn type_name(&self) -> &'static str {
        let value = self.raw();
        match () {
            _ if value.is_undefined() => "undefined",
            _ if value.is_null() => "null",
            _ if value.is_boolean() => "bool",
            _ if value.is_int32() => "int",
            _ if value.is_number() => "float",
            _ if value.is_string() => "string",
            _ if value.is_symbol() => "symbol",
            _ if value.is_bigint() => "bigint",
            _ if !context::active() => "object",
            _ if self.is_array() => "array",
            _ if self.is_function() => "function",
            _ if self.is_promise() => "promise",
            _ if self.is_error() => "exception",
            _ => "object",
        }
    }

    /// `self` seen as one of the wrappers, which are all `#[repr(transparent)]` over `Value`.
    fn cast<T>(&self) -> &T {
        // SAFETY: every wrapper is a `#[repr(transparent)]` chain down to `Value`.
        unsafe { &*std::ptr::from_ref(self).cast::<T>() }
    }

    /// The object it holds; it must be one.
    pub(crate) fn object(&self) -> *mut JSObject {
        self.raw().to_object()
    }
}

/// A number as SpiderMonkey keeps it: an int when it's a whole one in range.
pub(crate) fn number(value: f64) -> Raw {
    if value.fract() == 0.0 && value >= i32::MIN as f64 && value <= i32::MAX as f64 && !(value == 0.0 && value.is_sign_negative()) {
        Int32Value(value as i32)
    } else {
        DoubleValue(value)
    }
}

impl<'js> Value<'js> {
    pub fn into_value(self) -> Value<'js> {
        self
    }

    pub fn as_value(&self) -> &Value<'js> {
        self
    }
}

macro_rules! wrapper {
    ($(#[$doc:meta])* $name:ident($inner:ident), $check:ident, $type_name:literal) => {
        $(#[$doc])*
        #[repr(transparent)]
        #[derive(Clone, Debug)]
        pub struct $name<'js>(pub(crate) $inner<'js>);

        impl<'js> Deref for $name<'js> {
            type Target = $inner<'js>;
            fn deref(&self) -> &$inner<'js> {
                &self.0
            }
        }

        impl<'js> $name<'js> {
            pub fn into_value(self) -> Value<'js> {
                self.0.into_value()
            }

            pub fn as_value(&self) -> &Value<'js> {
                self.0.as_value()
            }
        }

        impl<'js> FromJs<'js> for $name<'js> {
            fn from_js(_: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
                if value.$check() {
                    Ok(value.cast::<$name<'js>>().clone())
                } else {
                    Err(Error::new_from_js(value.type_name(), $type_name))
                }
            }
        }

        impl<'js> IntoJs<'js> for $name<'js> {
            fn into_js(self, _: &Ctx<'js>) -> Result<Value<'js>> {
                Ok(self.into_value())
            }
        }
    };
}

wrapper!(
    /// A JS object: functions, arrays and promises are ones too.
    Object(Value), is_object, "object"
);
wrapper!(
    /// A JS function.
    Function(Object), is_function, "function"
);
wrapper!(
    /// A JS array.
    Array(Object), is_array, "array"
);
wrapper!(
    /// A JS promise.
    Promise(Object), is_promise, "promise"
);
wrapper!(
    /// A JS `Error`.
    Exception(Object), is_error, "exception"
);
wrapper!(
    /// A JS string.
    JsString(Value), is_string, "string"
);

/// Runs `f` with `key` as a property key, rooted.
fn with_key<R>(cx: *mut JSContext, key: &Value<'_>, f: impl FnOnce(jsapi::JS::HandleId) -> Result<R>) -> Result<R> {
    // SAFETY: the key and the id are rooted while `f` runs.
    unsafe {
        rooted!(in(cx) let mut id = PropertyKey::default());
        if !jsapi::JS_ValueToId(cx, key.handle().into(), id.handle_mut().into()) {
            return Err(error::take_pending(cx));
        }
        f(id.handle().into())
    }
}

impl<'js> Object<'js> {
    pub fn new(_: Ctx<'js>) -> Result<Self> {
        let cx = context::cx();
        // SAFETY: rooted at once.
        let object = unsafe { jsapi::JS_NewPlainObject(cx) };
        match object.is_null() {
            true => Err(error::take_pending(cx)),
            false => Ok(Object(Value::from_raw(ObjectValue(object)))),
        }
    }

    /// `this[key]`, converted.
    pub fn get<K: IntoJs<'js>, V: FromJs<'js>>(&self, key: K) -> Result<V> {
        let ctx = Ctx::current();
        let key = key.into_js(&ctx)?;
        let cx = context::cx();
        let value = with_key(cx, &key, |id| unsafe {
            // SAFETY: the object is held by `self`; the result is rooted.
            rooted!(in(cx) let object = self.object());
            rooted!(in(cx) let mut value = UndefinedValue());
            match crate::side::js(|| jsapi::JS_GetPropertyById(cx, object.handle().into(), id, value.handle_mut().into())) {
                true => Ok(Value::from_raw(value.get())),
                false => Err(error::take_pending(cx)),
            }
        })?;
        V::from_js(&ctx, value)
    }

    /// `this[key] = value`.
    pub fn set<K: IntoJs<'js>, V: IntoJs<'js>>(&self, key: K, value: V) -> Result<()> {
        let ctx = Ctx::current();
        let (key, value) = (key.into_js(&ctx)?, value.into_js(&ctx)?);
        let cx = context::cx();
        with_key(cx, &key, |id| unsafe {
            // SAFETY: as in `get`.
            rooted!(in(cx) let object = self.object());
            match crate::side::js(|| jsapi::JS_SetPropertyById(cx, object.handle().into(), id, value.handle().into())) {
                true => Ok(()),
                false => Err(error::take_pending(cx)),
            }
        })
    }

    /// Defines `key` as `value`, an own enumerable property: what a value made in Rust is built
    /// with. Unlike [`Object::set`] it can't run a setter, so it's Rust's time, not JS's.
    pub fn define<K: IntoJs<'js>, V: IntoJs<'js>>(&self, key: K, value: V) -> Result<()> {
        let ctx = Ctx::current();
        let (key, value) = (key.into_js(&ctx)?, value.into_js(&ctx)?);
        let cx = context::cx();
        with_key(cx, &key, |id| unsafe {
            // SAFETY: as in `get`.
            rooted!(in(cx) let object = self.object());
            let enumerate = u32::from(jsapi::JSPROP_ENUMERATE);
            match jsapi::JS_DefinePropertyById2(cx, object.handle().into(), id, value.handle().into(), enumerate) {
                true => Ok(()),
                false => Err(error::take_pending(cx)),
            }
        })
    }

    /// `key in this`.
    pub fn contains_key<K: IntoJs<'js>>(&self, key: K) -> Result<bool> {
        let key = key.into_js(&Ctx::current())?;
        let cx = context::cx();
        with_key(cx, &key, |id| unsafe {
            // SAFETY: as in `get`.
            rooted!(in(cx) let object = self.object());
            let mut found = false;
            match jsapi::JS_HasPropertyById(cx, object.handle().into(), id, &mut found) {
                true => Ok(found),
                false => Err(error::take_pending(cx)),
            }
        })
    }

    /// Its own enumerable string keys, in order.
    pub fn keys<K: FromJs<'js>>(&self) -> impl Iterator<Item = Result<K>> + 'js {
        let ctx = Ctx::current();
        let keys = (|| -> Result<Vec<Value<'js>>> {
            let keys: Function = ctx.globals().get::<_, Object>("Object")?.get("keys")?;
            let array: Array = keys.call((self.clone(),))?;
            array.iter().collect()
        })();
        let keys = match keys {
            Ok(keys) => keys.into_iter().map(Ok).collect(),
            Err(error) => vec![Err(error)],
        };
        keys.into_iter().map(move |key: Result<Value<'js>>| key.and_then(|key| K::from_js(&ctx, key)))
    }

    /// Its own enumerable properties, in order.
    pub fn props<K: FromJs<'js>, V: FromJs<'js>>(&self) -> impl Iterator<Item = Result<(K, V)>> + 'js {
        let object = self.clone();
        let ctx = Ctx::current();
        self.keys::<Value<'js>>().map(move |key| {
            let key = key?;
            let value = object.get::<_, V>(key.clone())?;
            Ok((K::from_js(&ctx, key)?, value))
        })
    }
}

/// Runs `f` with `values` as an argument list rooted on the stack (traced by every GC).
fn with_args<R>(cx: *mut JSContext, values: &[Value<'_>], f: impl FnOnce(&jsapi::JS::HandleValueArray) -> R) -> R {
    let vector = values.iter().map(Value::raw).collect::<Vec<_>>();
    rooted!(in(cx) let rooted: Vec<Raw> = vector);
    let array = jsapi::JS::HandleValueArray::from(&rooted);
    f(&array)
}

impl<'js> Function<'js> {
    /// Calls it with `args` (a tuple, `This(..)` first to give `this`).
    pub fn call<A: IntoArgs<'js>, R: FromJs<'js>>(&self, args: A) -> Result<R> {
        let ctx = Ctx::current();
        let (this, args) = args.into_args(&ctx)?;
        let this = this.unwrap_or_else(|| Value::from_raw(UndefinedValue()));
        let cx = context::cx();
        let value = with_args(cx, &args, |array| unsafe {
            // SAFETY: the function, `this` and the arguments are rooted; so is the result.
            rooted!(in(cx) let mut rval = UndefinedValue());
            match crate::side::js(|| jsapi::JS::Call(cx, this.handle().into(), self.handle().into(), array, rval.handle_mut().into())) {
                true => Ok(Value::from_raw(rval.get())),
                false => Err(error::take_pending(cx)),
            }
        })?;
        R::from_js(&ctx, value)
    }

    /// `new f(...args)`.
    pub fn construct<A: IntoArgs<'js>, R: FromJs<'js>>(&self, args: A) -> Result<R> {
        let ctx = Ctx::current();
        let (_, args) = args.into_args(&ctx)?;
        let cx = context::cx();
        let value = with_args(cx, &args, |array| unsafe {
            // SAFETY: as in `call`.
            rooted!(in(cx) let function = self.object());
            rooted!(in(cx) let mut object = std::ptr::null_mut::<JSObject>());
            match crate::side::js(|| jsapi::JS::Construct(cx, self.handle().into(), function.handle().into(), array, object.handle_mut().into())) {
                true => Ok(Value::from_raw(ObjectValue(object.get()))),
                false => Err(error::take_pending(cx)),
            }
        })?;
        R::from_js(&ctx, value)
    }

    /// A JS function calling the closure `f`.
    pub fn new<P, F: crate::convert::IntoJsFunc<'js, P> + 'static>(ctx: Ctx<'js>, f: F) -> Result<Self> {
        crate::class::closure(ctx, f)
    }

    /// The same function, its `name` set.
    pub fn with_name(self, name: &str) -> Result<Self> {
        let define: Function = Ctx::current().eval("(f, name) => Object.defineProperty(f, 'name', { value: name })")?;
        define.call::<_, ()>((self.clone(), name))?;
        Ok(self)
    }
}

impl<'js> Array<'js> {
    pub fn new(_: Ctx<'js>) -> Result<Self> {
        let cx = context::cx();
        // SAFETY: rooted at once.
        let array = unsafe { jsapi::JS::NewArrayObject1(cx, 0) };
        match array.is_null() {
            true => Err(error::take_pending(cx)),
            false => Ok(Array(Object(Value::from_raw(ObjectValue(array))))),
        }
    }

    pub fn len(&self) -> usize {
        let cx = context::cx();
        let mut length = 0;
        // SAFETY: the array is rooted for the call.
        unsafe {
            rooted!(in(cx) let object = self.object());
            if !jsapi::JS::GetArrayLength(cx, object.handle().into(), &mut length) {
                let _ = error::take_pending(cx);
            }
        }
        length as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get<V: FromJs<'js>>(&self, index: usize) -> Result<V> {
        self.0.get(index as u32)
    }

    pub fn set<V: IntoJs<'js>>(&self, index: usize, value: V) -> Result<()> {
        self.0.set(index as u32, value)
    }

    /// Defines element `index`, as [`Object::define`] does.
    pub fn define<V: IntoJs<'js>>(&self, index: usize, value: V) -> Result<()> {
        self.0.define(index as u32, value)
    }

    /// Its elements, converted, in order.
    pub fn iter<V: FromJs<'js>>(&self) -> impl Iterator<Item = Result<V>> + use<'_, 'js, V> {
        (0..self.len()).map(move |index| self.get(index))
    }
}

/// Where a promise stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromiseState {
    Pending,
    Resolved,
    Rejected,
}

impl<'js> Promise<'js> {
    pub fn state(&self) -> PromiseState {
        let cx = context::cx();
        // SAFETY: the promise is rooted for the call.
        unsafe {
            rooted!(in(cx) let promise = self.object());
            match jsapi::JS::GetPromiseState(promise.handle().into()) {
                jsapi::JS::PromiseState::Pending => PromiseState::Pending,
                jsapi::JS::PromiseState::Fulfilled => PromiseState::Resolved,
                jsapi::JS::PromiseState::Rejected => PromiseState::Rejected,
            }
        }
    }

    /// Its value once settled: the fulfilled value converted, or the rejection thrown (`catch`
    /// takes it). `None` while pending.
    pub fn result<T: FromJs<'js>>(&self) -> Option<Result<T>> {
        let state = self.state();
        if state == PromiseState::Pending {
            return None;
        }
        let ctx = Ctx::current();
        let cx = context::cx();
        // SAFETY: the promise and its result are rooted.
        let value = unsafe {
            rooted!(in(cx) let promise = self.object());
            rooted!(in(cx) let mut result = UndefinedValue());
            mozjs::glue::JS_GetPromiseResult(promise.handle().into(), result.handle_mut().into());
            if state == PromiseState::Rejected {
                // A rejection Rust takes counts as handled.
                jsapi::JS::SetAnyPromiseIsHandled(cx, promise.handle().into());
            }
            Value::from_raw(result.get())
        };
        Some(match state {
            PromiseState::Rejected => Err(ctx.throw(value)),
            _ => T::from_js(&ctx, value),
        })
    }

    /// Settles with it, checked once each time the future is polled.
    pub fn into_future<T: FromJs<'js>>(self) -> impl Future<Output = Result<T>> + 'js {
        poll_fn(move |_| match self.result() {
            Some(result) => Poll::Ready(result),
            None => Poll::Pending,
        })
    }
}

/// A value that may be a promise: its future awaits it if it is, and is ready at once if not.
pub struct MaybePromise<'js>(Value<'js>);

impl<'js> FromJs<'js> for MaybePromise<'js> {
    fn from_js(_: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
        Ok(Self(value))
    }
}

impl<'js> MaybePromise<'js> {
    pub async fn into_future<T: FromJs<'js>>(self) -> Result<T> {
        match self.0.clone().into_promise() {
            Some(promise) => promise.into_future().await,
            None => self.0.get(),
        }
    }
}

impl<'js> JsString<'js> {
    pub fn from_str(_: Ctx<'js>, text: &str) -> Result<Self> {
        let cx = context::cx();
        let units: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: the string is copied, and rooted at once.
        let string = unsafe { jsapi::JS_NewUCStringCopyN(cx, units.as_ptr(), units.len()) };
        match string.is_null() {
            true => Err(error::take_pending(cx)),
            false => Ok(JsString(Value::from_raw(StringValue(unsafe { &*string })))),
        }
    }

    #[allow(clippy::inherent_to_string)]
    pub fn to_string(&self) -> Result<String> {
        let cx = context::raw();
        let string = NonNull::new(self.raw().to_string()).ok_or_else(|| Error::Message("not a string".to_owned()))?;
        // SAFETY: the string is held by `self`.
        Ok(unsafe { mozjs::conversions::jsstr_to_string(&mozjs::context::JSContext::from_ptr(NonNull::new(cx).expect("a context")), string) })
    }
}

impl<'js> Exception<'js> {
    /// A new `Error` with `message`.
    pub fn from_message(ctx: Ctx<'js>, message: &str) -> Result<Self> {
        let error: Function = ctx.globals().get("Error")?;
        let object: Object = error.construct((message,))?;
        Ok(Exception(object))
    }

    /// The object, when it's an `Error`.
    pub fn from_object(object: Object<'js>) -> Option<Self> {
        object.is_error().then_some(Exception(object))
    }

    /// Throws a new `TypeError` with `message`.
    pub fn throw_type(ctx: &Ctx<'js>, message: &str) -> Error {
        let made = (|| -> Result<Value<'js>> {
            let error: Function = ctx.globals().get("TypeError")?;
            error.construct((message,))
        })();
        match made {
            Ok(value) => ctx.throw(value),
            Err(error) => error,
        }
    }

    /// Throws a new `Error` with `message`.
    pub fn throw_message(ctx: &Ctx<'js>, message: &str) -> Error {
        match Self::from_message(ctx.clone(), message) {
            Ok(exception) => exception.throw(),
            Err(error) => error,
        }
    }

    pub fn throw(self) -> Error {
        Ctx::current().throw(self.into_value())
    }

    pub fn message(&self) -> Option<String> {
        self.get::<_, Option<String>>("message").ok().flatten()
    }

    /// Its stack, "Name: message" first, on the TypeScript's own lines where it was compiled from
    /// TypeScript.
    pub fn stack(&self) -> Option<String> {
        let stack = self.get::<_, Option<String>>("stack").ok().flatten()?;
        Some(match context::current() {
            Some(state) => crate::stack::original(&state.loader, &stack),
            None => stack,
        })
    }
}

impl std::fmt::Display for Exception<'_> {
    /// Its stack, which starts with its name and message, else `name: message`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(stack) = self.stack() {
            return f.write_str(&stack);
        }
        let name = self.get::<_, Option<String>>("name").ok().flatten().unwrap_or_else(|| "Error".to_owned());
        write!(f, "{name}: {}", self.message().unwrap_or_default())
    }
}

/// A thrown value in words: an `Error`'s stack, a string itself, anything else as JSON or as
/// `String(value)` gives it.
pub(crate) fn describe(value: &Value<'_>) -> String {
    if let Some(exception) = value.as_object().cloned().and_then(Exception::from_object) {
        return exception.to_string();
    }
    if let Some(text) = value.as_string() {
        return text.to_string().unwrap_or_default();
    }
    let ctx = Ctx::current();
    match ctx.json_stringify(value.clone()) {
        Ok(Some(json)) => json.to_string().unwrap_or_default(),
        _ => crate::Coerced::<String>::from_js(&ctx, value.clone()).map(|text| text.0).unwrap_or_else(|_| format!("{value:?}")),
    }
}

/// `value` as the `this` or argument handle SpiderMonkey's calls take.
#[allow(dead_code)]
pub(crate) fn mutable(value: &mut Raw) -> MutableHandleValue<'_> {
    // SAFETY: callers pass a rooted location.
    unsafe { MutableHandleValue::from_marked_location(value) }
}
