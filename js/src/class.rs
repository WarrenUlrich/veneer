//! Rust types as JS classes, their getters and methods on a prototype each runtime makes the first
//! time, their constructor (when they have one) and statics on a function the API exports under
//! the class's name, which `instanceof` takes too.
//!
//! - A class's instance (`#[class]`) is an object of its `JSClass` holding the struct, boxed, in
//!   its reserved slot; its finalizer drops it.
//! - A value class's (`#[class(value)]`) is a plain object of its fields with the prototype: any
//!   object with the fields is read back as one.
//! - A keyed class's (`#[class(keyed)]`) instance is handed out again for the same key while
//!   anything holds it ([`Keyed`]).
//! - An enumeration's (`#[enumeration]`) variants are instances made once per runtime, so `===`
//!   compares them; its exported function holds them as frozen properties, with `values()`.

use std::{
    any::TypeId,
    collections::HashMap,
    ffi::{c_void, CString},
    hash::Hash,
    marker::PhantomData,
    ops::Deref,
    ptr,
    sync::{Mutex, PoisonError},
};

use mozjs::{
    jsapi::{self, GCContext, JSClass, JSClassOps, JSContext, JSNative, JSObject, Value as Raw, JSCLASS_FOREGROUND_FINALIZE, JSCLASS_RESERVED_SLOTS_SHIFT},
    jsval::{ObjectValue, PrivateValue, UndefinedValue},
    rooted,
};

use crate::{
    context,
    convert::{Args, IntoJsFunc},
    error::{self, Error, Result},
    Ctx, FromJs, Function, IntoJs, Object, Value,
};

/// A type with the JS lifetime in it, and the same type with another: a class keeps its
/// `'static` form on the JS heap.
///
/// # Safety
///
/// `Changed<'to>` must be `Self` with only the JS lifetime changed.
pub unsafe trait JsLifetime<'js> {
    type Changed<'to>: 'to;
}

/// A class: its name and members. Implemented by `#[class]` for the struct's `'static` form.
pub trait ClassDef: Sized + 'static {
    const NAME: &'static str;
    fn members() -> Vec<Member>;
    /// What `new` calls, when it can be made.
    fn constructor() -> Option<Native>;
    fn statics() -> Vec<Member>;
}

/// A class's getters, methods, constructor and statics, as `#[methods]` lists them.
pub trait ClassMembers {
    fn members() -> Vec<Member>;
    fn constructor() -> Option<Native>;
    fn statics() -> Vec<Member>;
}

/// A class or enumeration a module exports: its function, made in the runtime entered.
pub trait Exported {
    fn exported() -> Result<Value<'static>>;
}

/// How a method's `this` is read: borrowed from the instance it wraps, or (a value class) read
/// from its fields.
pub trait ThisArg: Sized {
    fn with_this<R>(value: &Value<'_>, f: impl FnOnce(&Self) -> R) -> Result<R>;
}

/// An enumeration's variants, by their JS names, in order.
pub trait EnumDef: ClassDef + Copy + PartialEq {
    const VARIANTS: &'static [(&'static str, Self)];
    fn ordinal(&self) -> u32;
}

/// A native function's signature.
pub type Native = unsafe extern "C" fn(*mut JSContext, u32, *mut Raw) -> bool;

/// A getter (with its setter, if it has one) or method on a class's prototype.
pub struct Member {
    pub name: &'static str,
    pub getter: bool,
    pub callback: Native,
    pub setter: Option<Native>,
}

impl Member {
    pub fn getter(name: &'static str, callback: Native) -> Self {
        Self { name, getter: true, callback, setter: None }
    }

    pub fn accessor(name: &'static str, getter: Native, setter: Native) -> Self {
        Self { name, getter: true, callback: getter, setter: Some(setter) }
    }

    pub fn method(name: &'static str, callback: Native) -> Self {
        Self { name, getter: false, callback, setter: None }
    }
}

/// Each class's `JSClass`, made once per loaded image and never freed: instances may outlive a
/// runtime, until the GC finalizes them.
static CLASSES: Mutex<Option<HashMap<TypeId, usize>>> = Mutex::new(None);

fn class_of<T: ClassDef>() -> *const JSClass {
    let mut classes = CLASSES.lock().unwrap_or_else(PoisonError::into_inner);
    let address = *classes.get_or_insert_with(HashMap::new).entry(TypeId::of::<T>()).or_insert_with(|| {
        let ops = Box::leak(Box::new(JSClassOps {
            addProperty: None,
            delProperty: None,
            enumerate: None,
            newEnumerate: None,
            resolve: None,
            mayResolve: None,
            finalize: Some(finalize::<T>),
            call: None,
            construct: None,
            trace: None,
        }));
        let name = CString::new(T::NAME).unwrap_or_default().into_raw();
        let class = Box::leak(Box::new(JSClass {
            name,
            flags: (1 << JSCLASS_RESERVED_SLOTS_SHIFT) | JSCLASS_FOREGROUND_FINALIZE,
            cOps: ops,
            spec: ptr::null(),
            ext: ptr::null(),
            oOps: ptr::null(),
        }));
        ptr::from_ref(class) as usize
    });
    address as *const JSClass
}

/// The struct an instance's slot holds, `None` once finalized or never set.
fn slot<T>(object: *mut JSObject) -> Option<*mut T> {
    let mut value = UndefinedValue();
    // SAFETY: `object` is an instance of a class with one reserved slot.
    unsafe { mozjs::glue::JS_GetReservedSlot(object, 0, &mut value) };
    (!value.is_undefined()).then(|| value.to_private().cast::<T>().cast_mut())
}

unsafe extern "C" fn finalize<T: ClassDef>(_: *mut GCContext, object: *mut JSObject) {
    if let Some(boxed) = slot::<T>(object) {
        drop(Box::from_raw(boxed));
    }
}

/// `T`'s prototype in the runtime entered, made the first time.
fn prototype<T: ClassDef>() -> Result<Value<'static>> {
    let state = context::current().ok_or_else(|| Error::Message("no runtime is entered".to_owned()))?;
    if let Some(prototype) = state.prototypes.borrow().get(&TypeId::of::<T>()) {
        return Ok(prototype.clone());
    }
    let prototype = Object::new(Ctx::current())?;
    let cx = context::cx();
    for member in T::members() {
        let name = CString::new(member.name).map_err(|_| Error::Message(format!("{}: a bad name", member.name)))?;
        // SAFETY: the prototype is rooted; the callbacks live as long as the image.
        let defined = unsafe {
            rooted!(in(cx) let object = prototype.object());
            match member.getter {
                true => jsapi::JS_DefineProperty1(cx, object.handle().into(), name.as_ptr(), Some(member.callback), member.setter, 0),
                false => !jsapi::JS_DefineFunction(cx, object.handle().into(), name.as_ptr(), Some(member.callback), 0, 0).is_null(),
            }
        };
        if !defined {
            return Err(error::take_pending(cx));
        }
    }
    let prototype = prototype.into_value();
    state.prototypes.borrow_mut().insert(TypeId::of::<T>(), prototype.clone());
    Ok(prototype)
}

/// A new instance of `T`'s class wrapping `value`.
pub fn instance<T: ClassDef>(value: T) -> Result<Value<'static>> {
    let prototype = prototype::<T>()?;
    let cx = context::cx();
    // SAFETY: the prototype and the new object are rooted; the box is the object's from now on.
    unsafe {
        rooted!(in(cx) let prototype = prototype.object());
        rooted!(in(cx) let object = jsapi::JS_NewObjectWithGivenProto(cx, class_of::<T>(), prototype.handle().into()));
        if object.get().is_null() {
            return Err(error::take_pending(cx));
        }
        let boxed = Box::into_raw(Box::new(value));
        jsapi::JS_SetReservedSlot(object.get(), 0, &PrivateValue(boxed.cast::<c_void>().cast_const()));
        Ok(Value::from_raw(ObjectValue(object.get())))
    }
}

/// A plain object with `T`'s prototype, for a value class's fields.
pub fn value_instance<T: ClassDef>() -> Result<Object<'static>> {
    let prototype = prototype::<T>()?;
    let cx = context::cx();
    // SAFETY: the prototype and the new object are rooted.
    unsafe {
        rooted!(in(cx) let prototype = prototype.object());
        rooted!(in(cx) let object = jsapi::JS_NewObjectWithGivenProto(cx, ptr::null(), prototype.handle().into()));
        if object.get().is_null() {
            return Err(error::take_pending(cx));
        }
        Ok(Value::from_raw(ObjectValue(object.get())).into_object().expect("an object"))
    }
}

/// Defines `object[name]` as an enumerable accessor: `getter`, and `setter` if it has one.
pub(crate) fn define_accessor(object: &Object<'_>, name: &str, getter: Native, setter: Option<Native>) -> Result<()> {
    let cx = context::cx();
    let name = CString::new(name).map_err(|_| Error::Message(format!("{name}: a bad name")))?;
    // SAFETY: the object is rooted for the call; the callbacks live as long as the image.
    unsafe {
        rooted!(in(cx) let object = object.as_value().raw().to_object());
        if !jsapi::JS_DefineProperty1(cx, object.handle().into(), name.as_ptr(), Some(getter), setter, u32::from(jsapi::JSPROP_ENUMERATE)) {
            return Err(error::take_pending(cx));
        }
    }
    Ok(())
}

/// Freezes `object`: no property added, removed or changed (an accessor's setter still sets).
pub(crate) fn freeze(object: &Object<'_>) -> Result<()> {
    let cx = context::cx();
    // SAFETY: the object is rooted for the call.
    unsafe {
        rooted!(in(cx) let object = object.as_value().raw().to_object());
        if !jsapi::JS_FreezeObject(cx, object.handle().into()) {
            return Err(error::take_pending(cx));
        }
    }
    Ok(())
}

/// Defines `value` as `object[name]` with JS's property attributes `attributes`.
pub(crate) fn define(object: &Object<'_>, name: &str, value: &Value<'_>, attributes: u8) -> Result<()> {
    let cx = context::cx();
    let name = CString::new(name).map_err(|_| Error::Message(format!("{name}: a bad name")))?;
    // SAFETY: both are rooted for the call.
    unsafe {
        rooted!(in(cx) let object = object.as_value().raw().to_object());
        rooted!(in(cx) let value = value.raw());
        if !jsapi::JS_DefineProperty(cx, object.handle().into(), name.as_ptr(), value.handle().into(), u32::from(attributes)) {
            return Err(error::take_pending(cx));
        }
    }
    Ok(())
}

/// `T`'s function in the runtime entered: its constructor (or one `new` refuses), whose
/// `prototype` is `T`'s, holding `T`'s statics.
pub fn constructor_of<T: ClassDef>() -> Result<Value<'static>> {
    unsafe extern "C" fn refuse<T: ClassDef>(cx: *mut JSContext, _: u32, _: *mut Raw) -> bool {
        error::throw(cx, &Error::Message(format!("{} isn't made with new: the API hands them out", T::NAME)));
        false
    }
    let constructor = T::constructor();
    let cx = context::cx();
    let name = CString::new(T::NAME).map_err(|_| Error::Message(format!("{}: a bad name", T::NAME)))?;
    let flags = if constructor.is_some() { jsapi::JSFUN_CONSTRUCTOR } else { 0 };
    // SAFETY: rooted at once.
    let function = unsafe { jsapi::JS_NewFunction(cx, Some(constructor.unwrap_or(refuse::<T>)), 0, flags, name.as_ptr()) };
    if function.is_null() {
        return Err(error::take_pending(cx));
    }
    // SAFETY: a function just made.
    let function = Value::from_raw(ObjectValue(unsafe { jsapi::JS_GetFunctionObject(function) })).into_object().expect("a function");
    let prototype = prototype::<T>()?;
    const HIDDEN: u8 = jsapi::JSPROP_READONLY | jsapi::JSPROP_PERMANENT;
    define(&function, "prototype", &prototype, HIDDEN)?;
    define(prototype.as_object().expect("an object"), "constructor", function.as_value(), 0)?;
    for member in T::statics() {
        define(&function, member.name, &native(member.name, Some(member.callback))?.into_value(), 0)?;
    }
    Ok(crate::private::relabel(function.into_value()))
}

/// A class whose instances each stand for one thing in the game (an NPC, a widget): while a script
/// holds the object for a key, its runtime hands that object out again for the key, so `===`
/// compares them.
pub trait Keyed: ClassDef {
    type Key: Hash + Eq + 'static;
    /// Its key; none for an instance that stands for nothing but itself (an item made with `new`).
    fn key(&self) -> Option<Self::Key>;
}

/// A runtime's objects of one keyed class, held weakly (`WeakRef`s), by key; dead ones are dropped
/// whenever the map has doubled.
struct Handles<K> {
    weak: HashMap<K, Value<'static>>,
    prune_at: usize,
}

/// The fewest handles of a class kept before dead ones are first dropped.
const PRUNE_FROM: usize = 64;

/// `WeakRef` and `WeakRef.prototype.deref` as the runtime had them when it first needed them.
fn weak_refs(state: &crate::runtime::State) -> Result<(Function<'static>, Function<'static>)> {
    if let Some(functions) = state.weak_refs.borrow().clone() {
        return Ok(functions);
    }
    let constructor: Function<'static> = Ctx::current().globals().get("WeakRef")?;
    let prototype: Object<'static> = constructor.as_value().as_object().expect("a function is an object").get("prototype")?;
    let functions = (constructor, prototype.get("deref")?);
    *state.weak_refs.borrow_mut() = Some(functions.clone());
    Ok(functions)
}

/// What a `WeakRef` holds, or `undefined` once it's collected.
fn deref(state: &crate::runtime::State, weak: &Value<'static>) -> Result<Value<'static>> {
    weak_refs(state)?.1.call((crate::convert::This(weak.clone()),))
}

/// The object the runtime handed out for `value`'s key while something still holds it, else a new
/// instance wrapping `value`.
pub fn keyed_instance<T: Keyed>(value: T) -> Result<Value<'static>> {
    let state = context::current().ok_or_else(|| Error::Message("no runtime is entered".to_owned()))?;
    let Some(key) = value.key() else { return instance(value) };
    let held = state.handles.borrow().get(&TypeId::of::<T>()).and_then(|handles| handles.downcast_ref::<Handles<T::Key>>()?.weak.get(&key).cloned());
    if let Some(weak) = held {
        let object = deref(&state, &weak)?;
        if object.is_object() {
            return Ok(object);
        }
    }
    let made = instance(value)?;
    let weak: Value<'static> = weak_refs(&state)?.0.construct((made.clone(),))?;
    let mut all = state.handles.borrow_mut();
    let handles = all.entry(TypeId::of::<T>()).or_insert_with(|| Box::new(Handles::<T::Key> { weak: HashMap::new(), prune_at: PRUNE_FROM }));
    let handles = handles.downcast_mut::<Handles<T::Key>>().expect("one class's handles");
    handles.weak.insert(key, weak);
    if handles.weak.len() >= handles.prune_at {
        // `deref` is the builtin's, which runs no script: the borrow can't be taken again meanwhile.
        handles.weak.retain(|_, weak| deref(&state, weak).map_or(true, |object| object.is_object()));
        handles.prune_at = (handles.weak.len() * 2).max(PRUNE_FROM);
    }
    Ok(made)
}

/// `T`'s variant `value`, made once per runtime.
pub fn enum_instance<T: EnumDef>(value: T) -> Result<Value<'static>> {
    let state = context::current().ok_or_else(|| Error::Message("no runtime is entered".to_owned()))?;
    let key = (TypeId::of::<T>(), value.ordinal());
    if let Some(made) = state.enums.borrow().get(&key) {
        return Ok(made.clone());
    }
    let made = instance(value)?;
    state.enums.borrow_mut().insert(key, made.clone());
    Ok(made)
}

/// An enumeration's function: [`constructor_of`]'s, holding each variant (frozen).
pub fn enum_object<T: EnumDef>() -> Result<Value<'static>> {
    let function = constructor_of::<T>()?.into_object().expect("a function");
    const CONSTANT: u8 = jsapi::JSPROP_ENUMERATE | jsapi::JSPROP_READONLY | jsapi::JSPROP_PERMANENT;
    for (name, variant) in T::VARIANTS {
        define(&function, name, &enum_instance(*variant)?, CONSTANT)?;
    }
    let cx = context::cx();
    // SAFETY: rooted for the call.
    unsafe {
        rooted!(in(cx) let object = function.as_value().raw().to_object());
        if !jsapi::JS_FreezeObject(cx, object.handle().into()) {
            return Err(error::take_pending(cx));
        }
    }
    Ok(function.into_value())
}

/// The `T` an instance wraps, while the value holds the instance alive.
pub fn unwrap<'a, T: ClassDef>(value: &'a Value<'_>) -> Option<&'a T> {
    let raw = value.raw();
    if !raw.is_object() {
        return None;
    }
    let object = raw.to_object();
    // SAFETY: an object `value` holds; its box lives until it's finalized, after `value` lets go.
    unsafe {
        if !ptr::eq(mozjs::rust::get_object_class(object), class_of::<T>()) {
            return None;
        }
        slot::<T>(object).map(|boxed| &*boxed)
    }
}

/// A handle to a JS instance of class `T`.
pub struct Class<'js, T> {
    object: Object<'js>,
    _type: PhantomData<T>,
}

impl<'js, T> Clone for Class<'js, T> {
    fn clone(&self) -> Self {
        Self { object: self.object.clone(), _type: PhantomData }
    }
}

impl<'js, T: JsLifetime<'js>> Class<'js, T>
where
    T::Changed<'static>: ClassDef,
{
    /// A new instance wrapping `value`.
    pub fn instance(_: Ctx<'js>, value: T) -> Result<Self> {
        // SAFETY: `Changed<'static>` is `T` with the JS lifetime changed, which only marks values.
        let value = unsafe { std::mem::transmute_copy::<T, T::Changed<'static>>(&std::mem::ManuallyDrop::new(value)) };
        let object = crate::private::relabel(instance(value)?).into_object().expect("an instance");
        Ok(Self { object, _type: PhantomData })
    }

    /// The struct it wraps.
    pub fn borrow(&self) -> ClassRef<'_, T> {
        let inner = unwrap::<T::Changed<'static>>(self.object.as_value()).expect("an instance of its class");
        // SAFETY: as in `instance`.
        ClassRef(unsafe { &*std::ptr::from_ref(inner).cast::<T>() })
    }

    pub fn into_value(self) -> Value<'js> {
        self.object.into_value()
    }
}

/// A borrow of what a [`Class`] wraps.
pub struct ClassRef<'a, T>(&'a T);

impl<T> Deref for ClassRef<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.0
    }
}

impl<'js, T: JsLifetime<'js>> FromJs<'js> for Class<'js, T>
where
    T::Changed<'static>: ClassDef,
{
    fn from_js(_: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
        match unwrap::<T::Changed<'static>>(&value) {
            Some(_) => Ok(Self { object: value.into_object().expect("an instance is an object"), _type: PhantomData }),
            None => Err(Error::new_from_js(value.type_name(), <T::Changed<'static> as ClassDef>::NAME)),
        }
    }
}

impl<'js, T> IntoJs<'js> for Class<'js, T> {
    fn into_js(self, _: &Ctx<'js>) -> Result<Value<'js>> {
        Ok(self.object.into_value())
    }
}

/// A native function named `name`.
pub(crate) fn native(name: &str, callback: JSNative) -> Result<Function<'static>> {
    let cx = context::cx();
    let name = CString::new(name).map_err(|_| Error::Message(format!("{name}: a bad name")))?;
    // SAFETY: rooted at once.
    let function = unsafe { jsapi::JS_NewFunction(cx, callback, 0, 0, name.as_ptr()) };
    if function.is_null() {
        return Err(error::take_pending(cx));
    }
    // SAFETY: a function just made.
    let object = unsafe { jsapi::JS_GetFunctionObject(function) };
    Ok(Value::from_raw(ObjectValue(object)).into_function().expect("a function"))
}

pub(crate) type ClosureFn = dyn Fn(&mut Args<'static>) -> Result<Value<'static>>;

/// The closure behind a [`Function::new`] function: its reserved slot points at it, in the
/// runtime's list, which lives as long as the function may be called.
unsafe extern "C" fn closure_callback(cx: *mut JSContext, argc: u32, vp: *mut Raw) -> bool {
    let args = jsapi::CallArgs::from_vp(vp, argc);
    let callee = args.callee();
    let slot = &*jsapi::js::GetFunctionNativeReserved(callee, 0);
    let closure = &*slot.to_private().cast::<Box<ClosureFn>>();
    crate::private::call(cx, argc, vp, |args| closure(args))
}

pub(crate) fn closure<'js, P, F: IntoJsFunc<'js, P> + 'static>(_: Ctx<'js>, f: F) -> Result<Function<'js>> {
    let erased: Box<ClosureFn> = Box::new(move |args: &mut Args<'static>| {
        // SAFETY: `'js` only marks values; this runs while a runtime is entered.
        let args = unsafe { &mut *std::ptr::from_mut(args).cast::<Args<'js>>() };
        let value = f.call(args)?;
        Ok(crate::private::erase(value))
    });
    let state = context::current().ok_or_else(|| Error::Message("no runtime is entered".to_owned()))?;
    let boxed = Box::new(erased);
    let pointer = std::ptr::from_ref::<Box<ClosureFn>>(&boxed).cast::<c_void>();
    state.closures.borrow_mut().push(boxed);
    let cx = context::cx();
    // SAFETY: rooted at once; the slot points into the runtime's list, which outlives the calls.
    unsafe {
        let function = jsapi::js::NewFunctionWithReserved(cx, Some(closure_callback), 0, 0, c"".as_ptr());
        if function.is_null() {
            return Err(error::take_pending(cx));
        }
        let object = jsapi::JS_GetFunctionObject(function);
        jsapi::js::SetFunctionNativeReserved(object, 0, &PrivateValue(pointer));
        Ok(crate::private::relabel(Value::from_raw(ObjectValue(object))).into_function().expect("a function"))
    }
}
