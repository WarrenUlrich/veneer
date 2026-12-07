//! Namespaces (a `#[module]`'s functions, constants and properties, built into a frozen object per
//! runtime, the ES module `<api>/<name>`'s default export), and the modules a runtime loads:
//! compiled as they're imported, TypeScript stripped of its types first.

use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::{CStr, CString},
    path::PathBuf,
    ptr::NonNull,
};

use mozjs::{
    jsapi::{self, JSContext, JSNative, JSObject, JSScript},
    jsval::ObjectValue,
    rooted,
    rust::{transform_str_to_source_text, CompileOptionsWrapper, HandleValue},
};

use crate::{
    class::Native,
    context,
    error::{self, Error, Result},
    runtime::RuntimeOptions,
    typescript, Object, Value,
};

/// A namespace's name and exports, as `#[module]` lists them.
pub trait ModuleDef {
    const NAME: &'static str;
    fn exports() -> Vec<Export>;
}

/// A namespace's name in JS and its exports.
pub type Namespace = (&'static str, fn() -> Vec<Export>);

/// Module `M`'s namespace.
pub const fn namespace<M: ModuleDef>() -> Namespace {
    (M::NAME, M::exports)
}

/// A function, constant or property (a getter, and its setter if it has one) a namespace exports.
pub enum Export {
    Function(&'static str, JSNative),
    Value(&'static str, fn() -> Result<Value<'static>>),
    Accessor(&'static str, Native, Option<Native>),
}

impl Export {
    pub fn function(name: &'static str, callback: Native) -> Self {
        Self::Function(name, Some(callback))
    }

    pub fn accessor(name: &'static str, getter: Native, setter: Option<Native>) -> Self {
        Self::Accessor(name, getter, setter)
    }

    /// Class or enumeration `T`'s function, under its name.
    pub fn of<T: crate::ClassDef + crate::Exported>() -> Self {
        Self::Value(T::NAME, T::exported)
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Function(name, _) | Self::Value(name, _) | Self::Accessor(name, ..) => name,
        }
    }
}

/// Where the namespace objects are kept: a symbol-keyed property of the global object.
pub(crate) const REGISTRY: &str = "veneer.api";

/// The helper the TypeScript compiler's legacy decorators import (a class's `@Manifest({...})`),
/// which every runtime serves.
const DECORATE: (&str, &str) = (
    "@oxc-project/runtime/helpers/decorate",
    "export default function decorate(decorators, target, key, desc) {\n  let result = key === undefined ? target : desc;\n  for (let i = decorators.length - 1; i >= 0; i--) result = (key === undefined ? decorators[i](result) : decorators[i](target, key, result)) || result;\n  return result;\n}\n",
);

/// Builds every namespace's object, frozen, under `globalThis[Symbol.for(REGISTRY)]`.
pub(crate) fn install(namespaces: &[Namespace]) -> Result<()> {
    let ctx = crate::Ctx::current();
    let registry = Object::new(ctx.clone())?;
    for (name, exports) in namespaces {
        let object = Object::new(ctx.clone())?;
        for export in exports() {
            match export {
                Export::Function(name, callback) => object.set(name, crate::class::native(name, callback)?)?,
                Export::Value(name, make) => object.set(name, make()?)?,
                Export::Accessor(name, getter, setter) => crate::class::define_accessor(&object, name, getter, setter)?,
            }
        }
        crate::class::freeze(&object)?;
        registry.set(*name, object)?;
    }
    let symbol: Value = ctx.eval(format!("Symbol.for({REGISTRY:?})"))?;
    ctx.globals().set(symbol, registry)
}

/// The ES module of namespace `name`: the namespace object as its default export, and its functions
/// and constants by name (a property can't be an export: it would be read once).
pub(crate) fn glue(name: &str, exports: &[Export]) -> String {
    let mut code = format!("const ns = globalThis[Symbol.for({REGISTRY:?})][{name:?}];\nexport default ns;\n");
    for (index, export) in exports.iter().enumerate() {
        if !matches!(export, Export::Accessor(..)) {
            code += &format!("const e{index} = ns[{:?}];\nexport {{ e{index} as {:?} }};\n", export.name(), export.name());
        }
    }
    code
}

/// Serves the index, the namespaces' glue, the run's sources and the files under its root, and
/// keeps each module compiled.
pub(crate) struct Loader {
    /// The API's module name.
    api: &'static str,
    sources: HashMap<String, String>,
    root: Option<PathBuf>,
    /// The files read so far.
    pub(crate) read: RefCell<Vec<PathBuf>>,
    /// The source maps of the TypeScript modules compiled, by name.
    maps: RefCell<HashMap<String, oxc_sourcemap::OwnedSourceMap>>,
    /// Each module compiled, by name: importing one twice gives the same module.
    compiled: RefCell<HashMap<String, Value<'static>>>,
}

impl Loader {
    pub(crate) fn new(options: &RuntimeOptions) -> Self {
        let api = options.api;
        let mut sources = HashMap::from([(specifier(api, DECORATE.0), DECORATE.1.to_owned())]);
        for (name, exports) in &options.namespaces {
            sources.insert(format!("{api}:{name}"), glue(name, &exports()));
        }
        for (name, code) in &options.sources {
            sources.insert(specifier(api, name), code.clone());
        }
        Self { api, sources, root: options.root.clone(), read: RefCell::default(), maps: RefCell::default(), compiled: RefCell::default() }
    }

    pub(crate) fn clear(&self) {
        self.compiled.borrow_mut().clear();
    }

    /// The file under the root a `script:/` name stands for; none for a name that could leave it.
    fn file(&self, url: &str) -> Option<PathBuf> {
        let mut file = self.root.clone()?;
        for segment in url.strip_prefix("script:/")?.split('/') {
            if matches!(segment, "" | "." | "..") || segment.contains(['\\', ':']) {
                return None;
            }
            file.push(segment);
        }
        Some(file)
    }

    fn exists(&self, url: &str) -> bool {
        self.sources.contains_key(url) || self.file(url).is_some_and(|file| file.is_file())
    }

    /// The module `url` names: itself, or the TypeScript (a file or one of the host's own modules)
    /// named without its extension or with `.js` for `.ts` (or `.tsx`).
    fn found(&self, url: String) -> Option<String> {
        if self.exists(&url) {
            return Some(url);
        }
        let stem = url.strip_suffix(".js").unwrap_or(&url);
        [format!("{stem}.ts"), format!("{stem}.tsx")].into_iter().find(|typescript| self.exists(typescript))
    }

    fn code(&self, url: &str) -> std::result::Result<String, String> {
        if let Some(code) = self.sources.get(url) {
            return Ok(code.clone());
        }
        let file = self.file(url).ok_or_else(|| format!("there's no module {url}"))?;
        let code = std::fs::read_to_string(&file).map_err(|error| format!("{}: {error}", file.display()))?;
        self.read.borrow_mut().push(file);
        Ok(code)
    }

    /// The module `name` imported from `referrer`, compiled the first time.
    fn module(&self, name: &str, referrer: &str, json: bool) -> std::result::Result<Value<'static>, String> {
        let url = resolve(self.api, name, referrer).and_then(|url| self.found(url)).ok_or_else(|| format!("there's no module {name:?} (imported by {referrer})"))?;
        if let Some(module) = self.compiled.borrow().get(&url) {
            return Ok(module.clone());
        }
        match (json, url.ends_with(".json")) {
            (false, true) => return Err(format!("{url} is JSON: import it with {{ type: \"json\" }}")),
            (true, false) => return Err(format!("{url} isn't JSON")),
            _ => {}
        }
        let mut code = self.code(&url)?;
        if url.ends_with(".ts") || url.ends_with(".tsx") {
            let (js, map) = typescript::compile(url.trim_start_matches("script:/"), &code, self.api)?;
            if let Ok(map) = oxc_sourcemap::OwnedSourceMap::from_json_string(&String::from_utf8_lossy(&map)) {
                self.maps.borrow_mut().insert(url.clone(), map);
            }
            code = js;
        }
        let module = compile(&url, &code, json).map_err(|error| error::describe(&error))?;
        self.compiled.borrow_mut().insert(url, module.clone());
        Ok(module)
    }

    /// `name:line:column` on the TypeScript's own line, for a module compiled from TypeScript.
    pub(crate) fn original(&self, name: &str, line: u32, column: u32) -> Option<(u32, u32)> {
        let maps = self.maps.borrow();
        let map = maps.get(name)?;
        let table = map.generate_lookup_table();
        let token = map.lookup_token(&table, line.checked_sub(1)?, column.saturating_sub(1))?;
        Some((token.get_src_line() + 1, token.get_src_col() + 1))
    }
}

/// The name a module stands for: `<api>:<name>` (a namespace, or the host's own), `<api>:index` or
/// `script:/<path>`.
fn specifier(api: &str, name: &str) -> String {
    if name == api {
        return format!("{api}:index");
    }
    if name.starts_with("script:") || name.strip_prefix(api).is_some_and(|rest| rest.starts_with(':')) {
        return name.to_owned();
    }
    match name.strip_prefix(api).and_then(|rest| rest.strip_prefix('/')) {
        Some(own) => format!("{api}:{own}"),
        None => format!("script:/{}", name.trim_start_matches('/')),
    }
}

/// `name` as imported from `referrer`: relative to its folder when it starts `./`, `../` or `/`,
/// within the referrer's kind (the scripts' files, or the API's own modules).
fn resolve(api: &str, name: &str, referrer: &str) -> Option<String> {
    if !(name.starts_with("./") || name.starts_with("../") || name.starts_with('/')) {
        return Some(specifier(api, name));
    }
    let own = format!("{api}:");
    let (scheme, base) = match referrer.strip_prefix(&own) {
        Some(base) => (own.as_str(), base),
        None => ("script:/", referrer.strip_prefix("script:/").unwrap_or("")),
    };
    let mut path: Vec<&str> = if name.starts_with('/') { Vec::new() } else { base.split('/').collect() };
    path.pop();
    for segment in name.trim_start_matches('/').split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                path.pop()?;
            }
            segment => path.push(segment),
        }
    }
    Some(format!("{scheme}{}", path.join("/")))
}

/// Compiles `code` as the module `url`.
fn compile(url: &str, code: &str, json: bool) -> Result<Value<'static>> {
    let cx = context::cx();
    let name = CString::new(url).map_err(|_| Error::Message(format!("{url}: a name with a NUL in it")))?;
    // SAFETY: the context is this thread's, in the runtime's realm; the module is rooted at once.
    unsafe {
        let wrapped = mozjs::context::JSContext::from_ptr(NonNull::new(cx).expect("a context"));
        let options = CompileOptionsWrapper::new(&wrapped, name, 1);
        let mut source = transform_str_to_source_text(code);
        let module = if json { jsapi::JS::CompileJsonModule1(cx, options.ptr, &mut source) } else { jsapi::JS::CompileModule1(cx, options.ptr, &mut source) };
        match NonNull::new(module) {
            Some(module) => Ok(Value::from_raw(ObjectValue(module.as_ptr()))),
            None => Err(error::take_pending(cx)),
        }
    }
}

/// Compiles `code` as the main module `name`, loads its imports, links and evaluates it: what it
/// gives is the evaluation's promise.
pub(crate) fn evaluate(loader: &Loader, name: &str, code: &str) -> std::result::Result<Value<'static>, String> {
    let cx = context::cx();
    let url = specifier(loader.api, name);
    let module = compile(&url, code, false).map_err(|error| error::describe(&error))?;
    loader.compiled.borrow_mut().insert(url.clone(), module.clone());
    thread_local! {
        static LOADED: RefCell<Option<std::result::Result<(), Value<'static>>>> = const { RefCell::new(None) };
    }
    unsafe extern "C" fn resolved(_: *mut JSContext, _: jsapi::JS::HandleValue) -> bool {
        LOADED.set(Some(Ok(())));
        true
    }
    unsafe extern "C" fn rejected(_: *mut JSContext, _: jsapi::JS::HandleValue, error: jsapi::JS::HandleValue) -> bool {
        LOADED.set(Some(Err(Value::from_raw(*error.ptr))));
        true
    }
    LOADED.set(None);
    // SAFETY: the module is rooted by `module`; the context is this thread's, in its realm.
    unsafe {
        rooted!(in(cx) let record = module.raw().to_object());
        let undefined = HandleValue::undefined();
        if !jsapi::JS::LoadRequestedModules(cx, record.handle().into(), undefined.into(), Some(resolved), Some(rejected)) {
            return Err(error::describe(&error::take_pending(cx)));
        }
        match LOADED.take() {
            Some(Ok(())) => {}
            Some(Err(error)) => return Err(crate::value::describe(&error)),
            None => return Err(format!("{name}: its modules didn't load at once")),
        }
        if !jsapi::JS::ModuleLink(cx, record.handle().into()) {
            return Err(error::describe(&error::take_pending(cx)));
        }
        rooted!(in(cx) let mut promise = mozjs::jsval::UndefinedValue());
        if !jsapi::JS::ModuleEvaluate(cx, record.handle().into(), promise.handle_mut().into()) {
            return Err(error::describe(&error::take_pending(cx)));
        }
        Ok(Value::from_raw(promise.get()))
    }
}

/// SpiderMonkey's hook for each import: finds, compiles and hands back the module, at once.
pub(crate) unsafe extern "C" fn load_hook(
    cx: *mut JSContext,
    referrer: jsapi::JS::Handle<*mut JSScript>,
    request: jsapi::JS::Handle<*mut JSObject>,
    _: jsapi::JS::Handle<jsapi::Value>,
    payload: jsapi::JS::Handle<jsapi::Value>,
    _: u32,
    _: jsapi::JS::ColumnNumberOneOrigin,
) -> bool {
    let Some(state) = context::current() else {
        error::report(cx, "modules load only in a runtime");
        return false;
    };
    let referrer_name = match (*referrer.ptr).is_null() {
        true => String::new(),
        false => CStr::from_ptr(jsapi::JS_GetScriptFilename(*referrer.ptr)).to_string_lossy().into_owned(),
    };
    let Some(specifier) = NonNull::new(jsapi::JS::GetModuleRequestSpecifier(cx, request)) else { return false };
    let specifier = mozjs::conversions::jsstr_to_string(&mozjs::context::JSContext::from_ptr(NonNull::new(cx).expect("a context")), specifier);
    let json = jsapi::JS::GetModuleRequestType(cx, request) == jsapi::JS::ModuleType::JSON;
    match state.loader.module(&specifier, &referrer_name, json) {
        Ok(module) => {
            rooted!(in(cx) let module = module.raw().to_object());
            jsapi::JS::FinishLoadingImportedModule(cx, referrer, request, payload, module.handle().into(), false)
        }
        Err(message) => {
            error::report(cx, &message);
            false
        }
    }
}
