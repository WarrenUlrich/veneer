//! The attributes that bind Rust to JS through veneer-js (SpiderMonkey):
//!
//! - `#[module(rename = "NPCs", rename_vars = "camelCase")] pub mod name { … }`: its `#[function]`
//!   fns, `pub const`s and `#[export] pub use path::to::Class;`es are a namespace's exports, listed
//!   by the struct `js_<name>` it adds beside the mod, which names the namespace (`rename`, else
//!   the mod's name). A function that's a read (synchronous, returning something, with no
//!   parameter but a `Ctx`) is a property, named without its `get_`, unless it's `#[js(method)]`;
//!   `set_x(value)` beside the read `x` is its setter. A module imported by name (`app/shell`, the
//!   plumbing) is `#[module(functions)]`: an ES module's export can't be a property.
//!   `#[js(ts = "…")]` on a function is veneer-dts's to read: TypeScript overloads written in place
//!   of the declaration it would make.
//! - `#[class(rename = "NPC")] pub struct S { … }`: S's instances are JS objects holding it, with
//!   its `#[methods]`. `#[class(keyed)]` hands out one object per key (`js::Keyed`), so `===`
//!   compares handles. `#[class(value)]` on a struct with named fields makes it data: an object of
//!   its fields (`#[js(default)]` ones may be left out) with the class's prototype, read back from
//!   any object that has them (`#[class(value, own_from_js)]` leaves `FromJs` to the type, and
//!   gives it `read_fields`).
//! - `#[enumeration(rename = "Skill")] pub enum E { … }`: a fieldless enum whose variants are
//!   per-runtime singletons with the getters `name` and `ordinal`, `toString()` and its
//!   `#[methods]`.
//! - `#[union] pub enum E { … }`: a fieldless enum that is its variant's name in JS, a camelCase
//!   string (`NOT_STARTED` is `"notStarted"`; `#[js(rename = "..")]` on a variant renames it):
//!   veneer-dts declares a string-literal union.
//! - `#[methods(rename_all = "camelCase", implements(A, B))] impl S { … }`: its `pub` methods with
//!   a receiver are the class's, a `#[js(constructor)]` fn is what `new` calls, `#[js(static)]` fns
//!   are the class's statics, and traits A and B add theirs. A read is a getter: a synchronous
//!   method returning something with no parameter but its receiver (and a `Ctx`), named without
//!   its `get_` (`get_name` reads `npc.name`), unless it's `#[js(method)]` (a read that costs real
//!   work or differs each call). `set_x(&self, value)` beside the read `x` is its setter.
//! - `#[methods(rename_all = "camelCase", extends(A))] pub trait T { … }`: a set of methods every
//!   class implementing it gets (each of T's methods, default or not, but `#[js(skip)]` ones),
//!   with A's. Its fns without a receiver are statics a namespace takes with
//!   `#[module(implements(T))]`, implemented by the module's `js_<name>` struct; the namespace's own
//!   function of the same name wins.
//! - `#[derive(IntoJs)]` / `#[derive(FromJs)]`: a struct as a plain object
//!   (`#[js(rename_all = "camelCase")]`, `#[js(rename = "..")]`, `#[js(skip)]`). An `Option`
//!   field that's `None` is left out.
//!
//! Generated code names the binding crate `js` (veneer-js under that name in Cargo.toml).

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::{
    parse::Parser, parse_macro_input, punctuated::Punctuated, spanned::Spanned, Attribute, Data, DeriveInput, Fields, FnArg, GenericParam, Ident, ImplItem, Item,
    ItemEnum, ItemImpl, ItemMod, ItemStruct, ItemTrait, Lifetime, LitStr, Meta, Path, ReturnType, Signature, Token, TraitItem, Type, Visibility,
};

#[derive(Default)]
struct Options {
    method: bool,
    functions: bool,
    keyed: bool,
    skip: bool,
    value: bool,
    own_from_js: bool,
    constructor: bool,
    is_static: bool,
    default: bool,
    rename: Option<String>,
    rename_all: Option<String>,
    rename_vars: Option<String>,
    implements: Vec<Path>,
    extends: Vec<Path>,
}

/// Reads `key = "value"`, `key(A, B)` and bare `key` options from attribute arguments.
fn parse_options(tokens: Tokens, options: &mut Options) -> syn::Result<()> {
    // `static` is a keyword, which a `Meta` can't be.
    let tokens = tokens.into_iter().map(|token| match token {
        proc_macro2::TokenTree::Ident(ident) if ident == "static" => proc_macro2::TokenTree::Ident(Ident::new("is_static", ident.span())),
        other => other,
    });
    let metas = Punctuated::<Meta, Token![,]>::parse_terminated.parse2(tokens.collect())?;
    for meta in metas {
        let key = meta.path().get_ident().map(ToString::to_string).unwrap_or_default();
        let value = || match &meta {
            Meta::NameValue(pair) => match &pair.value {
                syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(text), .. }) => Ok(text.value()),
                other => Err(syn::Error::new(other.span(), "expected a string")),
            },
            other => Err(syn::Error::new(other.span(), "expected key = \"value\"")),
        };
        let paths = || match &meta {
            Meta::List(list) => Ok(Punctuated::<Path, Token![,]>::parse_terminated.parse2(list.tokens.clone())?.into_iter().collect::<Vec<_>>()),
            other => Err(syn::Error::new(other.span(), "expected key(A, B)")),
        };
        match key.as_str() {
            "method" => options.method = true,
            "functions" => options.functions = true,
            "keyed" => options.keyed = true,
            "skip" => options.skip = true,
            "value" => options.value = true,
            "own_from_js" => options.own_from_js = true,
            "constructor" => options.constructor = true,
            "is_static" => options.is_static = true,
            "default" => options.default = true,
            "rename" => options.rename = Some(value()?),
            "rename_all" => options.rename_all = Some(value()?),
            "rename_vars" => options.rename_vars = Some(value()?),
            "implements" => options.implements = paths()?,
            // The declaration veneer-dts writes in place of the generated one.
            "ts" => {
                value()?;
            }
            "extends" => options.extends = paths()?,
            // Kept from rquickjs and meaningless here; `flat` is the index's and veneer-dts's to read.
            "rename_types" | "skip_trace" | "flat" => {}
            other => return Err(syn::Error::new(meta.span(), format!("unknown option `{other}`"))),
        }
    }
    Ok(())
}

/// `#[js(..)]` options among `attrs`, which are removed.
fn take_options(attrs: &mut Vec<Attribute>) -> syn::Result<Options> {
    let mut options = Options::default();
    let mut error = None;
    attrs.retain(|attr| {
        if !attr.path().is_ident("js") {
            return true;
        }
        if let Meta::List(list) = &attr.meta {
            if let Err(e) = parse_options(list.tokens.clone(), &mut options) {
                error = Some(e);
            }
        }
        false
    });
    error.map_or(Ok(options), Err)
}

/// Whether `attrs` has the attribute `name` (`#[name]` or `#[js::name]`), removing it.
fn take_marker(attrs: &mut Vec<Attribute>, name: &str) -> Option<Attribute> {
    let index = attrs.iter().position(|attr| attr.path().segments.last().is_some_and(|segment| segment.ident == name))?;
    Some(attrs.remove(index))
}

/// A union variant's JS name: its Rust name in `camelCase` (`NOT_STARTED` is `"notStarted"`,
/// `BoundaryObject` is `"boundaryObject"`).
fn union_name(variant: &str) -> String {
    let name = camel(variant);
    let mut chars = name.chars();
    chars.next().map(|first| first.to_lowercase().chain(chars).collect()).unwrap_or_default()
}

/// `snake_case` (or `SCREAMING_CASE`) as `camelCase`.
fn camel(snake: &str) -> String {
    let lower = if snake.chars().any(char::is_lowercase) { snake.to_owned() } else { snake.to_lowercase() };
    let mut words = lower.split('_');
    let first = words.next().unwrap_or_default().to_owned();
    words.fold(first, |name, word| {
        let mut chars = word.chars();
        name + &chars.next().map(|c| c.to_uppercase().chain(chars).collect::<String>()).unwrap_or_default()
    })
}

fn js_name(rust: &Ident, options: &Options, casing: Option<&str>) -> String {
    let rust = rust.to_string();
    let rust = rust.strip_prefix("r#").unwrap_or(&rust);
    match (&options.rename, casing) {
        (Some(rename), _) => rename.clone(),
        (None, Some("camelCase")) => camel(rust),
        _ => rust.to_owned(),
    }
}

/// Whether a method is a getter: synchronous, returning something, with no parameter but its
/// receiver and a `Ctx`, and neither `#[js(method)]` nor one of JS's own protocol methods.
fn is_getter(sig: &Signature, options: &Options) -> bool {
    let protocol = matches!(options.rename.as_deref(), Some("toString" | "toJSON" | "valueOf"));
    let only_receiver = matches!(sig.inputs.first(), Some(FnArg::Receiver(_)))
        && sig.inputs.iter().skip(1).all(|input| matches!(input, FnArg::Typed(arg) if is_type(&arg.ty, "Ctx")));
    !options.method && !protocol && sig.asyncness.is_none() && only_receiver && !matches!(sig.output, ReturnType::Default)
}

/// Whether a namespace's function (or a trait's static) is a read, as [`is_getter`] decides for a
/// method: synchronous, returning something, with no parameter but a `Ctx`.
fn is_static_getter(sig: &Signature, options: &Options) -> bool {
    let only_ctx = sig.inputs.iter().all(|input| matches!(input, FnArg::Typed(arg) if is_type(&arg.ty, "Ctx")));
    !options.method && sig.asyncness.is_none() && only_ctx && !matches!(sig.output, ReturnType::Default)
}

/// The property a function sets, by its Rust name: `set_x(value)`, synchronous, with one parameter
/// besides its receiver and a `Ctx`, returning nothing. It's a setter when `x` is a getter beside it.
fn setter_of(sig: &Signature, options: &Options) -> Option<String> {
    let name = sig.ident.to_string();
    let property = name.strip_prefix("set_")?;
    let params = sig.inputs.iter().filter(|input| matches!(input, FnArg::Typed(arg) if !is_type(&arg.ty, "Ctx"))).count();
    let returns_nothing = match &sig.output {
        ReturnType::Default => true,
        ReturnType::Type(_, ty) => matches!(&**ty, Type::Path(path) if path.path.segments.last().is_some_and(|segment| segment.ident == "Result" && matches!(&segment.arguments, syn::PathArguments::AngleBracketed(args) if matches!(args.args.first(), Some(syn::GenericArgument::Type(Type::Tuple(unit))) if unit.elems.is_empty())))),
    };
    (!options.method && sig.asyncness.is_none() && params == 1 && returns_nothing).then(|| property.to_owned())
}

/// What a function is to JS: a function, a read, or the setter of the read named.
enum Role {
    Function,
    Getter,
    Setter(String),
}

/// A namespace's (or a class's, or a trait's) members as they're found: each one's JS name,
/// callback and role.
#[derive(Default)]
struct Members(Vec<(String, Tokens, Role)>);

impl Members {
    /// An error at `span` when two members share a JS name (a read named as a function is).
    fn check(&self, span: proc_macro2::Span) -> syn::Result<()> {
        let names: Vec<&String> = self.0.iter().filter(|(_, _, role)| !matches!(role, Role::Setter(property) if self.0.iter().any(|(name, _, role)| name == property && matches!(role, Role::Getter)))).map(|(name, ..)| name).collect();
        match names.iter().enumerate().find(|(index, name)| names[..*index].contains(name)) {
            Some((_, name)) => Err(syn::Error::new(span, format!("two members are called `{name}` in JS"))),
            None => Ok(()),
        }
    }

    /// `function(name, callback)` for each function, `accessor(name, getter, setter)` for each read:
    /// a setter is its read's, or a function when there's no read of its property.
    fn exports(self, function: impl Fn(&str, &Tokens) -> Tokens, accessor: impl Fn(&str, &Tokens, Option<&Tokens>) -> Tokens) -> Vec<Tokens> {
        let is_read = |property: &str| self.0.iter().any(|(name, _, role)| name == property && matches!(role, Role::Getter));
        let setter = |property: &str| self.0.iter().find(|(_, _, role)| matches!(role, Role::Setter(of) if of == property)).map(|(_, callback, _)| callback);
        self.0
            .iter()
            .filter_map(|(name, callback, role)| match role {
                Role::Function => Some(function(name, callback)),
                Role::Getter => Some(accessor(name, callback, setter(name))),
                Role::Setter(property) if is_read(property) => None,
                Role::Setter(_) => Some(function(name, callback)),
            })
            .collect()
    }
}

/// A function's role, and its JS name (a read's without its `get_`): `is_read` says whether it's a
/// read; the property a setter sets is named as a read's would be.
fn role(sig: &Signature, options: &Options, casing: Option<&str>, is_read: bool) -> (String, Role) {
    if is_read {
        return (member_name(&sig.ident, options, casing, true), Role::Getter);
    }
    let name = js_name(&sig.ident, options, casing);
    match setter_of(sig, options) {
        Some(property) => (name, Role::Setter(js_name(&Ident::new(&property, sig.ident.span()), &Options::default(), casing))),
        None => (name, Role::Function),
    }
}

/// A method's JS name: a getter's without its `get_` (`get_name` reads `name`).
fn member_name(rust: &Ident, options: &Options, casing: Option<&str>, getter: bool) -> String {
    let name = rust.to_string();
    match name.strip_prefix("get_") {
        Some(read) if getter && options.rename.is_none() => js_name(&Ident::new(read, rust.span()), options, casing),
        _ => js_name(rust, options, casing),
    }
}

/// Whether a type's last path segment is `name`.
fn is_type(ty: &Type, name: &str) -> bool {
    matches!(ty, Type::Path(path) if path.path.segments.last().is_some_and(|segment| segment.ident == name))
}

/// Whether a function returns a `Result`: the call gets a `?`.
fn is_result(output: &ReturnType) -> bool {
    matches!(output, ReturnType::Type(_, ty) if is_type(ty, "Result"))
}

/// The parameters' bindings and how each is read, the receiver left out.
fn parameters(sig: &Signature) -> (Vec<Ident>, Tokens) {
    let mut names = Vec::new();
    let mut reads = Tokens::new();
    for (index, input) in sig.inputs.iter().enumerate() {
        if let FnArg::Typed(_) = input {
            let name = format_ident!("__a{index}");
            reads.extend(quote!(let #name = __args.arg()?;));
            names.push(name);
        }
    }
    (names, reads)
}

/// The body of a generated callback: read the arguments, make the call, convert or spawn.
fn call_body(sig: &Signature, call: Tokens, clone_this: bool) -> Tokens {
    let (_, reads) = parameters(sig);
    let question = is_result(&sig.output).then(|| quote!(?));
    let clone = clone_this.then(|| quote!(let __this = ::std::clone::Clone::clone(__this);));
    if sig.asyncness.is_some() {
        quote! {
            #reads
            #clone
            let __ctx = __args.ctx();
            ::js::private::spawn(async move {
                let __out = #call.await #question;
                ::js::IntoJs::into_js(__out, &__ctx).map(::js::private::erase)
            })
        }
    } else {
        quote! {
            #reads
            let __ctx = __args.ctx();
            let __out = #call #question;
            ::js::IntoJs::into_js(__out, &__ctx).map(::js::private::erase)
        }
    }
}

/// A native function calling `call` with its arguments: a module's function, a constructor or a static.
fn free_callback(callback: &Ident, sig: &Signature, call: Tokens, vis: Tokens) -> Tokens {
    let body = call_body(sig, call, false);
    quote! {
        #[doc(hidden)]
        #[allow(non_snake_case, clippy::all)]
        #vis unsafe extern "C" fn #callback(cx: *mut ::js::private::RawContext, argc: u32, vp: *mut ::js::private::RawValue) -> bool {
            ::js::private::call(cx, argc, vp, |__args| { #body })
        }
    }
}

/// `#[module(rename = "NPCs", rename_vars = "camelCase")] pub mod name { … }`.
#[proc_macro_attribute]
pub fn module(args: TokenStream, input: TokenStream) -> TokenStream {
    let mut options = Options::default();
    if let Err(error) = parse_options(args.into(), &mut options) {
        return error.to_compile_error().into();
    }
    let module = parse_macro_input!(input as ItemMod);
    module_impl(module, &options).unwrap_or_else(|error| error.to_compile_error()).into()
}

fn module_impl(mut module: ItemMod, module_options: &Options) -> syn::Result<Tokens> {
    let options = module_options;
    let name = module.ident.clone();
    let js_namespace = options.rename.clone().unwrap_or_else(|| name.to_string());
    let Some((_, items)) = &mut module.content else {
        return Err(syn::Error::new(module.span(), "#[module] needs the module's items inline"));
    };
    let casing = options.rename_vars.as_deref();
    let mut callbacks = Vec::new();
    let mut exports = Vec::new();
    let mut functions = Members::default();
    for item in items.iter_mut() {
        match item {
            Item::Fn(function) if function.attrs.iter().any(|attr| attr.path().segments.last().is_some_and(|segment| segment.ident == "function")) => {
                take_marker(&mut function.attrs, "function");
                let options = take_options(&mut function.attrs)?;
                if options.skip {
                    continue;
                }
                let is_read = !module_options.functions && is_static_getter(&function.sig, &options);
                let (js, role) = role(&function.sig, &options, casing, is_read);
                let rust = &function.sig.ident;
                let callback = format_ident!("__js_{}", rust.to_string().trim_start_matches("r#"));
                let (names, _) = parameters(&function.sig);
                callbacks.push(free_callback(&callback, &function.sig, quote!(#rust(#(#names),*)), quote!(pub)));
                functions.0.push((js, quote!(#name::#callback), role));
            }
            Item::Use(item) if item.attrs.iter().any(|attr| attr.path().segments.last().is_some_and(|segment| segment.ident == "export")) => {
                take_marker(&mut item.attrs, "export");
                let syn::UseTree::Path(path) = &item.tree else {
                    return Err(syn::Error::new(item.span(), "#[export] on `pub use path::to::Type;`"));
                };
                let mut tree = &*path.tree;
                while let syn::UseTree::Path(path) = tree {
                    tree = &path.tree;
                }
                let syn::UseTree::Name(type_name) = tree else {
                    return Err(syn::Error::new(item.span(), "#[export] on `pub use path::to::Type;`"));
                };
                let ident = &type_name.ident;
                // Under the class's JS name (`NPC` for `Npc`).
                exports.push(quote!(::js::Export::of::<#name::#ident>()));
            }
            Item::Const(constant) if matches!(constant.vis, Visibility::Public(_)) => {
                let options = take_options(&mut constant.attrs)?;
                if options.skip {
                    continue;
                }
                // A constant keeps its SCREAMING_CASE name.
                let js = js_name(&constant.ident, &options, None);
                let rust = &constant.ident;
                exports.push(quote! {
                    ::js::private::Export::Value(#js, || ::js::IntoJs::into_js(#name::#rust, &::js::Ctx::current()).map(::js::private::erase))
                });
            }
            _ => {}
        }
    }
    functions.check(module.ident.span())?;
    exports.extend(functions.exports(
        |js, callback| quote!(::js::private::Export::function(#js, #callback)),
        |js, getter, setter| {
            let setter = setter.map_or(quote!(::std::option::Option::None), |setter| quote!(::std::option::Option::Some(#setter as ::js::private::Native)));
            quote!(::js::private::Export::accessor(#js, #getter, #setter))
        },
    ));
    let marker = format_ident!("js_{}", name);
    for callback in callbacks {
        items.push(syn::parse2(callback)?);
    }
    let vis = &module.vis;
    let implements = &options.implements;
    Ok(quote! {
        #module

        /// The namespace's exports.
        #[allow(non_camel_case_types)]
        #vis struct #marker;

        impl ::js::ModuleDef for #marker {
            const NAME: &'static str = #js_namespace;
            fn exports() -> ::std::vec::Vec<::js::Export> {
                let mut exports: ::std::vec::Vec<::js::Export> = ::std::vec![#(#exports),*];
                #(
                    let inherited = <#marker as #implements>::__js_statics();
                    let inherited: ::std::vec::Vec<_> = inherited.into_iter().filter(|export| !exports.iter().any(|own| own.name() == export.name())).collect();
                    exports.extend(inherited);
                )*
                exports
            }
        }
    })
}

/// Marks a module's exported function; `#[module]` does the work.
#[proc_macro_attribute]
pub fn function(_: TokenStream, input: TokenStream) -> TokenStream {
    input
}

/// Marks a class a module exports (`#[export] pub use path::to::Type;`); `#[module]` does the work.
#[proc_macro_attribute]
pub fn export(_: TokenStream, input: TokenStream) -> TokenStream {
    input
}

/// The type with every lifetime made `'static`.
fn static_type(ty: &Type) -> Type {
    struct Statics;
    impl syn::visit_mut::VisitMut for Statics {
        fn visit_lifetime_mut(&mut self, lifetime: &mut Lifetime) {
            *lifetime = Lifetime::new("'static", lifetime.span());
        }
    }
    let mut ty = ty.clone();
    syn::visit_mut::VisitMut::visit_type_mut(&mut Statics, &mut ty);
    ty
}

/// `#[class(rename = "NPC")] pub struct S { … }`, or `#[class(value)]`.
#[proc_macro_attribute]
pub fn class(args: TokenStream, input: TokenStream) -> TokenStream {
    let mut options = Options::default();
    if let Err(error) = parse_options(args.into(), &mut options) {
        return error.to_compile_error().into();
    }
    let item = parse_macro_input!(input as ItemStruct);
    class_impl(item, &options).unwrap_or_else(|error| error.to_compile_error()).into()
}

fn class_impl(mut item: ItemStruct, options: &Options) -> syn::Result<Tokens> {
    let mut fields = Vec::new();
    for field in item.fields.iter_mut() {
        fields.push((field.ident.clone(), take_options(&mut field.attrs)?, field.ty.clone()));
    }
    let name = &item.ident;
    let js = options.rename.clone().unwrap_or_else(|| name.to_string());
    let lifetimes = item.generics.params.iter().filter(|param| matches!(param, GenericParam::Lifetime(_))).count();
    if item.generics.params.len() != lifetimes || lifetimes > 1 {
        return Err(syn::Error::new(item.generics.span(), "a #[class] may have one lifetime, its JS one, and no other parameters"));
    }
    let (fixed, js_type, own_lifetime) = if lifetimes == 1 {
        (quote!(#name<'static>), quote!(#name<'js>), Tokens::new())
    } else {
        (quote!(#name), quote!(#name), quote! {
            unsafe impl<'js> ::js::JsLifetime<'js> for #name {
                type Changed<'to> = #name;
            }
        })
    };
    let class_def = quote! {
        impl ::js::Exported for #fixed {
            fn exported() -> ::js::Result<::js::Value<'static>> {
                ::js::private::constructor_of::<#fixed>()
            }
        }

        impl ::js::ClassDef for #fixed {
            const NAME: &'static str = #js;
            fn members() -> ::std::vec::Vec<::js::Member> {
                <#fixed as ::js::ClassMembers>::members()
            }
            fn constructor() -> ::std::option::Option<::js::private::Native> {
                <#fixed as ::js::ClassMembers>::constructor()
            }
            fn statics() -> ::std::vec::Vec<::js::Member> {
                <#fixed as ::js::ClassMembers>::statics()
            }
        }
    };
    if !options.value {
        let make = if options.keyed { quote!(keyed_instance) } else { quote!(class_instance) };
        return Ok(quote! {
            #item

            #own_lifetime

            #class_def

            impl<'js> ::js::IntoJs<'js> for #js_type {
                fn into_js(self, _: &::js::Ctx<'js>) -> ::js::Result<::js::Value<'js>> {
                    // SAFETY: the two differ only in the JS lifetime, which only marks values.
                    let fixed = unsafe { ::std::mem::transmute_copy::<#js_type, #fixed>(&::std::mem::ManuallyDrop::new(self)) };
                    ::js::private::#make(fixed).map(::js::private::relabel)
                }
            }

            impl<'js> ::js::FromJs<'js> for #js_type {
                fn from_js(_: &::js::Ctx<'js>, value: ::js::Value<'js>) -> ::js::Result<Self> {
                    let fixed = ::js::private::class_clone::<#fixed>(&value)?;
                    // SAFETY: as above.
                    Ok(unsafe { ::std::mem::transmute_copy::<#fixed, #js_type>(&::std::mem::ManuallyDrop::new(fixed)) })
                }
            }

            impl ::js::ThisArg for #fixed {
                fn with_this<R>(value: &::js::Value<'_>, f: impl FnOnce(&Self) -> R) -> ::js::Result<R> {
                    ::js::private::with_instance::<Self, R>(value, f)
                }
            }
        });
    }
    if lifetimes != 0 {
        return Err(syn::Error::new(item.generics.span(), "a #[class(value)] holds plain data: no JS lifetime"));
    }
    let casing = Some("camelCase");
    let mut sets = Tokens::new();
    let mut gets = Tokens::new();
    for (ident, field_options, ty) in &fields {
        let ident = ident.as_ref().ok_or_else(|| syn::Error::new(item.span(), "a #[class(value)] has named fields"))?;
        let key = LitStr::new(&js_name(ident, field_options, casing), ident.span());
        sets.extend(quote!(::js::private::field(&object, #key, ::std::clone::Clone::clone(&self.#ident))?;));
        gets.extend(if field_options.default || is_type(ty, "Option") {
            quote!(#ident: object.get::<_, ::std::option::Option<#ty>>(#key)?.unwrap_or_default(),)
        } else {
            quote!(#ident: object.get(#key)?,)
        });
    }
    let from_js = (!options.own_from_js).then(|| {
        quote! {
            impl<'js> ::js::FromJs<'js> for #name {
                fn from_js(ctx: &::js::Ctx<'js>, value: ::js::Value<'js>) -> ::js::Result<Self> {
                    let object = <::js::Object<'js> as ::js::FromJs<'js>>::from_js(ctx, value)?;
                    Self::read_fields(&object)
                }
            }
        }
    });
    Ok(quote! {
        #item

        #own_lifetime

        #class_def

        impl #name {
            /// Reads its fields from `object`.
            #[allow(dead_code)]
            pub(crate) fn read_fields(object: &::js::Object<'_>) -> ::js::Result<Self> {
                Ok(Self { #gets })
            }
        }

        impl<'js> ::js::IntoJs<'js> for #name {
            fn into_js(self, _: &::js::Ctx<'js>) -> ::js::Result<::js::Value<'js>> {
                let object = ::js::private::value_instance::<#name>()?;
                #sets
                Ok(::js::private::relabel(object.into_value()))
            }
        }

        #from_js

        impl ::js::ThisArg for #name {
            fn with_this<R>(value: &::js::Value<'_>, f: impl FnOnce(&Self) -> R) -> ::js::Result<R> {
                let this = <#name as ::js::FromJs>::from_js(&::js::Ctx::current(), ::js::private::relabel(value.clone()))?;
                Ok(f(&this))
            }
        }
    })
}

/// `#[enumeration(rename = "Skill")] pub enum E { … }`.
#[proc_macro_attribute]
pub fn enumeration(args: TokenStream, input: TokenStream) -> TokenStream {
    let mut options = Options::default();
    if let Err(error) = parse_options(args.into(), &mut options) {
        return error.to_compile_error().into();
    }
    let item = parse_macro_input!(input as ItemEnum);
    enumeration_impl(item, &options).unwrap_or_else(|error| error.to_compile_error()).into()
}

fn enumeration_impl(mut item: ItemEnum, options: &Options) -> syn::Result<Tokens> {
    let name = &item.ident;
    let js = options.rename.clone().unwrap_or_else(|| name.to_string());
    let mut variants = Vec::new();
    let mut ordinals = Vec::new();
    for (index, variant) in item.variants.iter_mut().enumerate() {
        if !matches!(variant.fields, Fields::Unit) {
            return Err(syn::Error::new(variant.span(), "an #[enumeration]'s variants have no fields"));
        }
        let variant_options = take_options(&mut variant.attrs)?;
        let ident = &variant.ident;
        let js = variant_options.rename.unwrap_or_else(|| ident.to_string());
        let index = index as u32;
        variants.push(quote!((#js, #name::#ident)));
        ordinals.push(quote!(#name::#ident => #index));
    }
    Ok(quote! {
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        #item

        unsafe impl<'js> ::js::JsLifetime<'js> for #name {
            type Changed<'to> = #name;
        }

        impl ::js::ClassDef for #name {
            const NAME: &'static str = #js;
            fn members() -> ::std::vec::Vec<::js::Member> {
                let mut members = ::js::private::enum_members::<#name>();
                members.extend(<#name as ::js::ClassMembers>::members());
                members
            }
            fn constructor() -> ::std::option::Option<::js::private::Native> {
                None
            }
            fn statics() -> ::std::vec::Vec<::js::Member> {
                let mut statics = ::js::private::enum_statics::<#name>();
                statics.extend(<#name as ::js::ClassMembers>::statics());
                statics
            }
        }

        impl ::js::Exported for #name {
            fn exported() -> ::js::Result<::js::Value<'static>> {
                ::js::private::enum_object::<#name>()
            }
        }

        impl ::js::EnumDef for #name {
            const VARIANTS: &'static [(&'static str, Self)] = &[#(#variants),*];
            fn ordinal(&self) -> u32 {
                match self { #(#ordinals),* }
            }
        }

        impl<'js> ::js::IntoJs<'js> for #name {
            fn into_js(self, _: &::js::Ctx<'js>) -> ::js::Result<::js::Value<'js>> {
                ::js::private::enum_instance(self).map(::js::private::relabel)
            }
        }

        impl<'js> ::js::FromJs<'js> for #name {
            fn from_js(_: &::js::Ctx<'js>, value: ::js::Value<'js>) -> ::js::Result<Self> {
                ::js::private::class_clone::<#name>(&value)
            }
        }

        impl ::js::ThisArg for #name {
            fn with_this<R>(value: &::js::Value<'_>, f: impl FnOnce(&Self) -> R) -> ::js::Result<R> {
                ::js::private::with_instance::<Self, R>(value, f)
            }
        }
    })
}

/// `#[union] pub enum E { … }`.
#[proc_macro_attribute]
pub fn union(args: TokenStream, input: TokenStream) -> TokenStream {
    let mut options = Options::default();
    if let Err(error) = parse_options(args.into(), &mut options) {
        return error.to_compile_error().into();
    }
    let item = parse_macro_input!(input as ItemEnum);
    union_impl(item).unwrap_or_else(|error| error.to_compile_error()).into()
}

fn union_impl(mut item: ItemEnum) -> syn::Result<Tokens> {
    let name = &item.ident;
    let mut names = Vec::new();
    let mut idents = Vec::new();
    for variant in item.variants.iter_mut() {
        if !matches!(variant.fields, Fields::Unit) {
            return Err(syn::Error::new(variant.span(), "a #[union]'s variants have no fields"));
        }
        let variant_options = take_options(&mut variant.attrs)?;
        names.push(variant_options.rename.unwrap_or_else(|| union_name(&variant.ident.to_string())));
        idents.push(variant.ident.clone());
    }
    let expected = names.iter().map(|name| format!("{name:?}")).collect::<Vec<_>>().join(" | ");
    Ok(quote! {
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        #item

        impl #name {
            /// Its name in JS.
            #[allow(dead_code)]
            pub fn js_name(self) -> &'static str {
                match self { #(#name::#idents => #names),* }
            }
        }

        impl<'js> ::js::IntoJs<'js> for #name {
            fn into_js(self, ctx: &::js::Ctx<'js>) -> ::js::Result<::js::Value<'js>> {
                ::js::IntoJs::into_js(self.js_name(), ctx)
            }
        }

        impl<'js> ::js::FromJs<'js> for #name {
            fn from_js(ctx: &::js::Ctx<'js>, value: ::js::Value<'js>) -> ::js::Result<Self> {
                let text = <::std::string::String as ::js::FromJs>::from_js(ctx, value)?;
                match text.as_str() {
                    #(#names => Ok(#name::#idents),)*
                    other => Err(::js::Error::Message(::std::format!("{other:?} isn't one of {}", #expected))),
                }
            }
        }
    })
}

/// `#[methods(rename_all = "camelCase", implements(A))] impl S { … }`, or the same on a trait
/// (`extends(A)`).
#[proc_macro_attribute]
pub fn methods(args: TokenStream, input: TokenStream) -> TokenStream {
    let mut options = Options::default();
    if let Err(error) = parse_options(args.into(), &mut options) {
        return error.to_compile_error().into();
    }
    let result = match syn::parse::<ItemTrait>(input.clone()) {
        Ok(item) => trait_methods_impl(item, &options),
        Err(_) => {
            let item = parse_macro_input!(input as ItemImpl);
            methods_impl(item, &options)
        }
    };
    result.unwrap_or_else(|error| error.to_compile_error()).into()
}

/// How a method's callback is generic (`generics`), and how it's named (`turbofish`).
struct Callback {
    generics: Tokens,
    turbofish: Tokens,
}

fn member(callback: &Ident, sig: &Signature, call: Tokens, this: &Tokens, generic: &Callback) -> Tokens {
    let body = call_body(sig, call, sig.asyncness.is_some());
    let generics = &generic.generics;
    quote! {
        #[doc(hidden)]
        #[allow(non_snake_case, clippy::all)]
        unsafe extern "C" fn #callback #generics(cx: *mut ::js::private::RawContext, argc: u32, vp: *mut ::js::private::RawValue) -> bool {
            ::js::private::method::<#this>(cx, argc, vp, |__this: &#this, __args| { #body })
        }
    }
}

/// A class's method, as [`Members::exports`] makes one.
fn class_method(js: &str, callback: &Tokens) -> Tokens {
    quote!(::js::Member::method(#js, #callback))
}

/// A class's read, and its setter if it has one.
fn class_accessor(js: &str, getter: &Tokens, setter: Option<&Tokens>) -> Tokens {
    match setter {
        Some(setter) => quote!(::js::Member::accessor(#js, #getter, #setter)),
        None => quote!(::js::Member::getter(#js, #getter)),
    }
}

fn methods_impl(mut item: ItemImpl, options: &Options) -> syn::Result<Tokens> {
    let fixed = static_type(&item.self_ty);
    let type_name = match &*item.self_ty {
        Type::Path(path) => path.path.segments.last().map(|segment| segment.ident.to_string()).unwrap_or_default(),
        other => return Err(syn::Error::new(other.span(), "#[methods] on a struct's impl")),
    };
    let casing = options.rename_all.as_deref();
    let this = quote!(#fixed);
    let mut callbacks = Vec::new();
    let mut own = Members::default();
    let mut statics = Vec::new();
    let mut constructor = quote!(::std::option::Option::None);
    for impl_item in item.items.iter_mut() {
        let ImplItem::Fn(method) = impl_item else { continue };
        let method_options = take_options(&mut method.attrs)?;
        let has_receiver = matches!(method.sig.inputs.first(), Some(FnArg::Receiver(_)));
        let rust = &method.sig.ident;
        let short = rust.to_string();
        let short = short.trim_start_matches("r#");
        if method_options.skip || !matches!(method.vis, Visibility::Public(_)) {
            continue;
        }
        let (names, _) = parameters(&method.sig);
        if method_options.constructor || method_options.is_static {
            if has_receiver {
                return Err(syn::Error::new(method.sig.span(), "a constructor or static has no receiver"));
            }
            let callback = format_ident!("__js_{}_{}", type_name, short);
            callbacks.push(free_callback(&callback, &method.sig, quote!(<#fixed>::#rust(#(#names),*)), Tokens::new()));
            if method_options.constructor {
                constructor = quote!(::std::option::Option::Some(#callback as ::js::private::Native));
            } else {
                let js = js_name(rust, &method_options, casing);
                statics.push(quote!(::js::Member::method(#js, #callback)));
            }
            continue;
        }
        if !has_receiver {
            continue;
        }
        let (js, role) = role(&method.sig, &method_options, casing, is_getter(&method.sig, &method_options));
        let callback = format_ident!("__js_{}_{}", type_name, short);
        let plain = Callback { generics: Tokens::new(), turbofish: Tokens::new() };
        callbacks.push(member(&callback, &method.sig, quote!(__this.#rust(#(#names),*)), &this, &plain));
        own.0.push((js, quote!(#callback), role));
    }
    own.check(item.self_ty.span())?;
    let members = own.exports(class_method, class_accessor);
    let implements = &options.implements;
    Ok(quote! {
        #item

        #(#callbacks)*

        impl ::js::ClassMembers for #fixed {
            fn members() -> ::std::vec::Vec<::js::Member> {
                let mut members: ::std::vec::Vec<::js::Member> = ::std::vec::Vec::new();
                #(members.extend(<#fixed as #implements>::__js_members());)*
                members.extend([#(#members),*]);
                members
            }
            fn constructor() -> ::std::option::Option<::js::private::Native> {
                #constructor
            }
            fn statics() -> ::std::vec::Vec<::js::Member> {
                ::std::vec![#(#statics),*]
            }
        }
    })
}

fn trait_methods_impl(mut item: ItemTrait, options: &Options) -> syn::Result<Tokens> {
    let trait_name = item.ident.clone();
    let casing = options.rename_all.as_deref();
    let this = quote!(__T);
    let mut callbacks = Vec::new();
    let mut own = Members::default();
    let mut static_callbacks = Vec::new();
    let mut statics = Members::default();
    for trait_item in item.items.iter_mut() {
        let TraitItem::Fn(method) = trait_item else { continue };
        let method_options = take_options(&mut method.attrs)?;
        if method_options.skip {
            continue;
        }
        let rust = &method.sig.ident;
        let (names, _) = parameters(&method.sig);
        if !matches!(method.sig.inputs.first(), Some(FnArg::Receiver(_))) {
            let (js, role) = role(&method.sig, &method_options, casing, is_static_getter(&method.sig, &method_options));
            let callback = format_ident!("__js_static_{}", rust.to_string().trim_start_matches("r#"));
            let body = call_body(&method.sig, quote!(<__T as #trait_name>::#rust(#(#names),*)), false);
            static_callbacks.push(quote! {
                #[allow(non_snake_case, clippy::all)]
                unsafe extern "C" fn #callback<__T: #trait_name + 'static>(cx: *mut ::js::private::RawContext, argc: u32, vp: *mut ::js::private::RawValue) -> bool {
                    ::js::private::call(cx, argc, vp, |__args| { #body })
                }
            });
            statics.0.push((js, quote!(#callback::<Self>), role));
            continue;
        }
        let (js, role) = role(&method.sig, &method_options, casing, is_getter(&method.sig, &method_options));
        let callback = format_ident!("__js_{}", rust.to_string().trim_start_matches("r#"));
        // Generic over the class: each implementing class gets its own copy.
        let generic = Callback { generics: quote!(<__T: #trait_name + ::js::ThisArg + ::std::clone::Clone + 'static>), turbofish: quote!(::<Self>) };
        // An async method's receiver is the clone its future owns.
        let receiver = if method.sig.asyncness.is_some() { quote!(&__this) } else { quote!(__this) };
        callbacks.push(member(&callback, &method.sig, quote!(<__T as #trait_name>::#rust(#receiver, #(#names),*)), &this, &generic));
        let turbofish = &generic.turbofish;
        own.0.push((js, quote!(#callback #turbofish), role));
    }
    let members = own.exports(class_method, class_accessor);
    let has_statics = !statics.0.is_empty();
    let statics = statics.exports(
        |js, callback| quote!(::js::Export::function(#js, #callback)),
        |js, getter, setter| {
            let setter = setter.map_or(quote!(::std::option::Option::None), |setter| quote!(::std::option::Option::Some(#setter as ::js::private::Native)));
            quote!(::js::Export::accessor(#js, #getter, #setter))
        },
    );
    let extends = &options.extends;
    let collect: syn::TraitItem = syn::parse2(quote! {
        #[doc(hidden)]
        fn __js_members() -> ::std::vec::Vec<::js::Member>
        where
            Self: Sized + ::js::ThisArg + ::std::clone::Clone + 'static,
        {
            #(#callbacks)*
            let mut members: ::std::vec::Vec<::js::Member> = ::std::vec::Vec::new();
            #(members.extend(<Self as #extends>::__js_members());)*
            members.extend([#(#members),*]);
            members
        }
    })?;
    item.items.push(collect);
    if has_statics {
        let collect: syn::TraitItem = syn::parse2(quote! {
            #[doc(hidden)]
            fn __js_statics() -> ::std::vec::Vec<::js::Export>
            where
                Self: Sized + 'static,
            {
                #(#static_callbacks)*
                ::std::vec![#(#statics),*]
            }
        })?;
        item.items.push(collect);
    }
    // Its async methods' futures run on the JS thread: no `Send` to promise.
    item.attrs.push(syn::parse_quote!(#[allow(async_fn_in_trait)]));
    Ok(quote!(#item))
}

/// `#[derive(IntoJs)]`: a struct with named fields as a plain object.
#[proc_macro_derive(IntoJs, attributes(js))]
pub fn derive_into_js(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    derive(input, true).unwrap_or_else(|error| error.to_compile_error()).into()
}

/// `#[derive(FromJs)]`: a struct with named fields read from an object.
#[proc_macro_derive(FromJs, attributes(js))]
pub fn derive_from_js(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    derive(input, false).unwrap_or_else(|error| error.to_compile_error()).into()
}

fn derive(mut input: DeriveInput, into: bool) -> syn::Result<Tokens> {
    let options = take_options(&mut input.attrs)?;
    let Data::Struct(data) = &mut input.data else {
        return Err(syn::Error::new(input.span(), "IntoJs and FromJs derive for structs"));
    };
    let Fields::Named(fields) = &mut data.fields else {
        return Err(syn::Error::new(input.span(), "IntoJs and FromJs derive for structs with named fields"));
    };
    let name = &input.ident;
    let lifetime = input.generics.lifetimes().next().map(|param| param.lifetime.clone());
    if input.generics.params.len() > usize::from(lifetime.is_some()) {
        return Err(syn::Error::new(input.generics.span(), "IntoJs and FromJs derive for structs with at most a JS lifetime"));
    }
    let (impl_generics, js) = match &lifetime {
        Some(lifetime) => (quote!(<#lifetime>), quote!(#lifetime)),
        None => (quote!(<'js>), quote!('js)),
    };
    let ty = match &lifetime {
        Some(lifetime) => quote!(#name<#lifetime>),
        None => quote!(#name),
    };
    let mut sets = Tokens::new();
    let mut gets = Tokens::new();
    for field in &mut fields.named {
        let field_options = take_options(&mut field.attrs)?;
        let ident = field.ident.clone().expect("a named field");
        if field_options.skip {
            gets.extend(quote!(#ident: ::std::default::Default::default(),));
            continue;
        }
        let key = LitStr::new(&js_name(&ident, &field_options, options.rename_all.as_deref()), ident.span());
        sets.extend(if is_type(&field.ty, "Option") {
            quote!(if let ::std::option::Option::Some(value) = self.#ident { object.define(#key, value)?; })
        } else {
            quote!(object.define(#key, self.#ident)?;)
        });
        gets.extend(quote!(#ident: object.get(#key)?,));
    }
    Ok(if into {
        quote! {
            impl #impl_generics ::js::IntoJs<#js> for #ty {
                fn into_js(self, ctx: &::js::Ctx<#js>) -> ::js::Result<::js::Value<#js>> {
                    let object = ::js::Object::new(ctx.clone())?;
                    #sets
                    Ok(object.into_value())
                }
            }
        }
    } else {
        quote! {
            impl #impl_generics ::js::FromJs<#js> for #ty {
                fn from_js(ctx: &::js::Ctx<#js>, value: ::js::Value<#js>) -> ::js::Result<Self> {
                    let object = <::js::Object<#js> as ::js::FromJs<#js>>::from_js(ctx, value)?;
                    Ok(Self { #gets })
                }
            }
        }
    })
}
