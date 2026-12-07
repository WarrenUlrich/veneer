//! TypeScript, compiled as it's loaded: oxc strips the types (and compiles what has code in it:
//! enums, namespaces, parameter properties, legacy decorators) without checking them, and a source
//! map takes stacks back to the `.ts` lines.
//!
//! A `.tsx` file's JSX is Solid's kind, for veneer-ui's runtime (`<api>/ui`): a component runs once,
//! and what reads a signal updates by itself. So before oxc's JSX transform (the automatic runtime,
//! from `<api>/ui/jsx-runtime`), every dynamic expression in it (an attribute's value or a child
//! that isn't a literal, a name or a function) is made a getter, `__veneerReactive(() => (…))`,
//! which the runtime reads inside an effect; a component's element children are made getters too,
//! so it decides when (and whether) they're made. Events (`on…`) and `ref` are passed as they are.
//! The getters go in as text, on the lines they were on, so stacks keep their lines.

use std::path::Path;

use oxc::{
    allocator::Allocator,
    ast::ast::{Expression, JSXAttributeItem, JSXAttributeName, JSXAttributeValue, JSXChild, JSXElement, JSXElementName, JSXExpression, JSXFragment, Program},
    ast_visit::{walk, Visit},
    codegen::{Codegen, CodegenOptions},
    diagnostics::Diagnostics,
    parser::Parser,
    semantic::SemanticBuilder,
    span::{GetSpan, SourceType},
    transformer::{DecoratorOptions, JsxOptions, TransformOptions, Transformer},
};

/// The global veneer-ui's runtime defines, which marks the getters the JSX pass makes.
macro_rules! reactive {
    () => {
        "__veneerReactive"
    };
}

/// The JS for `code`, the TypeScript file `name`, and its source map; or its errors, with their
/// lines. Its JSX imports its runtime from `<api>/ui/jsx-runtime`.
pub(crate) fn compile(name: &str, code: &str, api: &str) -> Result<(String, Vec<u8>), String> {
    // A compiler bug mustn't take the game with it.
    std::panic::catch_unwind(|| compile_unguarded(name, code, api)).unwrap_or_else(|_| Err(format!("{name}: the TypeScript compiler failed on it")))
}

fn compile_unguarded(name: &str, code: &str, api: &str) -> Result<(String, Vec<u8>), String> {
    // Each `<file>:<line>:<column>: <message>`, as a stack gives places.
    let errors = |diagnostics: Diagnostics| {
        let lines = diagnostics.into_iter().map(|error| {
            let error = error.inner_owned();
            let start = error.labels.first().map_or(0, |label| label.span().start as usize);
            let before = code.get(..start).unwrap_or(code);
            let (line, column) = (before.matches('\n').count() + 1, before.rsplit('\n').next().unwrap_or("").chars().count() + 1);
            let help = error.help.map(|help| format!(" ({help})")).unwrap_or_default();
            format!("{name}:{line}:{column}: {}{help}", error.message)
        });
        Err(lines.collect::<Vec<_>>().join("\n"))
    };
    let tsx = name.ends_with(".tsx");
    let allocator = Allocator::default();
    let source_type = if tsx { SourceType::tsx() } else { SourceType::ts() };
    let parsed = Parser::new(&allocator, code, source_type).parse();
    if !parsed.diagnostics.is_empty() {
        return errors(parsed.diagnostics);
    }
    let reactive;
    let mut program = if tsx {
        // Parsed again with the getters in: the first parse only found where they go.
        reactive = reactive_jsx(code, &parsed.program);
        let reparsed = Parser::new(&allocator, &reactive, source_type).parse();
        if !reparsed.diagnostics.is_empty() {
            return errors(reparsed.diagnostics);
        }
        reparsed.program
    } else {
        parsed.program
    };
    let scoping = SemanticBuilder::new().with_enum_eval(true).build(&program).semantic.into_scoping();
    // Decorators are TypeScript's legacy ones (`@Manifest({...})` on a class), whose helper every
    // runtime serves as `@oxc-project/runtime/helpers/decorate`.
    let decorator = DecoratorOptions { legacy: true, ..DecoratorOptions::default() };
    let options = TransformOptions { jsx: JsxOptions { import_source: Some(format!("{api}/ui")), pure: false, ..JsxOptions::default() }, decorator, ..TransformOptions::default() };
    let transformed = Transformer::new(&allocator, Path::new(name), &options).build_with_scoping(scoping, &mut program);
    if !transformed.diagnostics.is_empty() {
        return errors(transformed.diagnostics);
    }
    // The map's source is the file's name, which resolves against the module's URL to that URL.
    let file = name.rsplit('/').next().unwrap_or(name);
    let options = CodegenOptions { source_map_path: Some(file.into()), ..CodegenOptions::default() };
    let output = Codegen::new().with_options(options).build(&program);
    Ok((output.code, output.map.map(|map| map.to_json_string().into_bytes()).unwrap_or_default()))
}

/// `code` with its JSX's dynamic expressions made getters (see the module's docs).
fn reactive_jsx(code: &str, program: &Program<'_>) -> String {
    let mut edits = Edits::default();
    edits.visit_program(program);
    // In place order; at one place, a getter closing before one opening, and inner ones closing
    // first (they were found later).
    edits.inserts.sort_by_key(|&(at, order, _)| (at, order));
    let mut out = String::with_capacity(code.len() + edits.inserts.len() * 24);
    let mut from = 0;
    for (at, _, text) in edits.inserts {
        out.push_str(&code[from..at as usize]);
        out.push_str(text);
        from = at as usize;
    }
    out.push_str(&code[from..]);
    out
}

/// Where the getters' text goes: a place in the code, its order there, the text.
#[derive(Default)]
struct Edits {
    inserts: Vec<(u32, i64, &'static str)>,
}

impl Edits {
    fn wrap(&mut self, start: u32, end: u32, open: &'static str, close: &'static str) {
        let found = self.inserts.len() as i64;
        self.inserts.push((start, found, open));
        // Closing before anything opens there, the innermost first.
        self.inserts.push((end, i64::MIN / 2 - found, close));
    }

    fn expression(&mut self, expression: &JSXExpression<'_>) {
        if let Some(expression) = expression.as_expression().filter(|expression| dynamic(expression)) {
            let span = expression.span();
            self.wrap(span.start, span.end, concat!(reactive!(), "(() => ("), "))");
        }
    }

    fn children(&mut self, children: &[JSXChild<'_>], component: bool) {
        for child in children {
            match child {
                JSXChild::ExpressionContainer(container) => self.expression(&container.expression),
                JSXChild::Element(element) if component => self.wrap(element.span.start, element.span.end, concat!("{", reactive!(), "(() => "), ")}"),
                JSXChild::Fragment(fragment) if component => self.wrap(fragment.span.start, fragment.span.end, concat!("{", reactive!(), "(() => "), ")}"),
                _ => {}
            }
        }
    }
}

impl<'a> Visit<'a> for Edits {
    fn visit_jsx_element(&mut self, element: &JSXElement<'a>) {
        for item in &element.opening_element.attributes {
            let JSXAttributeItem::Attribute(attribute) = item else { continue };
            let name = match &attribute.name {
                JSXAttributeName::Identifier(name) => name.name.as_str(),
                JSXAttributeName::NamespacedName(name) => name.name.name.as_str(),
            };
            let event = name.len() > 2 && name.starts_with("on") && name[2..].starts_with(|first: char| first.is_ascii_uppercase());
            if let (false, Some(JSXAttributeValue::ExpressionContainer(container))) = (event || name == "ref", &attribute.value) {
                self.expression(&container.expression);
            }
        }
        self.children(&element.children, is_component(&element.opening_element.name));
        walk::walk_jsx_element(self, element);
    }

    fn visit_jsx_fragment(&mut self, fragment: &JSXFragment<'a>) {
        self.children(&fragment.children, false);
        walk::walk_jsx_fragment(self, fragment);
    }
}

/// A component's tag (`<Show>`, `<ui.Row>`), not an element's (`<view>`).
fn is_component(name: &JSXElementName<'_>) -> bool {
    match name {
        JSXElementName::Identifier(name) => name.name.starts_with(|first: char| first.is_ascii_uppercase()),
        JSXElementName::NamespacedName(_) => false,
        _ => true,
    }
}

/// Whether `expression` may read a signal: anything but a literal, a name or a function.
fn dynamic(expression: &Expression<'_>) -> bool {
    match expression {
        Expression::BooleanLiteral(_)
        | Expression::NullLiteral(_)
        | Expression::NumericLiteral(_)
        | Expression::BigIntLiteral(_)
        | Expression::StringLiteral(_)
        | Expression::RegExpLiteral(_)
        | Expression::Identifier(_)
        | Expression::ArrowFunctionExpression(_)
        | Expression::FunctionExpression(_) => false,
        Expression::TemplateLiteral(template) => !template.expressions.is_empty(),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_go_and_enums_compile() {
        let (js, map) = compile("a.ts", "import type { Tile } from \"app\";\nenum Kind { A, B }\nexport const at = (x: number, y: number): Tile => ({ x, y, plane: Kind.B as number });\n", "app").unwrap();
        assert!(!js.contains("Tile") && !js.contains(": number"), "{js}");
        assert!(js.contains("Kind[Kind[\"B\"] = 1]"), "{js}");
        assert!(String::from_utf8(map).unwrap().contains("\"sources\":[\"a.ts\"]"));
    }

    #[test]
    fn jsx_reads_signals_in_getters_and_imports_the_ui_runtime() {
        let code = "import { createSignal, Show } from \"app/ui\";\nexport function Panel() {\n  const [count, setCount] = createSignal(0);\n  const label: string = \"x\";\n  return <window title=\"Loot\"><text size={14} color={count() > 3 ? \"red\" : label}>Divines: {count()} {label}</text><button onClick={() => setCount(c => c + 1)}>+1</button><Show when={count()}><text>{count()}</text></Show></window>;\n}\n";
        let (js, _) = compile("p.tsx", code, "app").unwrap();
        assert!(js.contains("from \"app/ui/jsx-runtime\""), "{js}");
        // The dynamic ones are getters; the literal, the name and the handler aren't.
        assert!(js.contains("color: __veneerReactive(() => count() > 3"), "{js}");
        assert!(js.contains("size: 14"), "{js}");
        assert!(js.contains("__veneerReactive(() => count())"), "{js}");
        assert!(js.contains("onClick: () => setCount"), "{js}");
        assert!(!js.contains("__veneerReactive(() => label)"), "{js}");
        // A component's element child is made when it says.
        assert!(js.contains("children: __veneerReactive(() => _jsx(\"text\""), "{js}");
        assert!(!js.contains(": string"), "{js}");
    }

    #[test]
    fn class_decorators_import_their_helper() {
        let (js, _) = compile("d.ts", "@ScriptManifest({ name: \"X\" })\nexport default class extends AbstractScript {\n  onLoop(): number { return 600; }\n}\n", "app").unwrap();
        assert!(js.contains("import _decorate from \"@oxc-project/runtime/helpers/decorate\""), "{js}");
        assert!(js.contains("_decorate([ScriptManifest({ name: \"X\" })], _default)"), "{js}");
    }

    #[test]
    fn jsx_keeps_its_lines() {
        let code = "export const A = () => <view>\n{x()}\n</view>;\nthrow new Error(\"here\");\n";
        let reactive = reactive_jsx(code, &Parser::new(&Allocator::default(), code, SourceType::tsx()).parse().program);
        assert_eq!(reactive.lines().count(), code.lines().count());
        assert_eq!(reactive.lines().nth(3), code.lines().nth(3));
    }

    #[test]
    fn syntax_errors_name_the_file_and_line() {
        let error = compile("dir/bad.ts", "const a: number = 1;\nconst b = (;\n", "app").unwrap_err();
        assert_eq!(error, "dir/bad.ts:2:12: Unexpected token");
    }
}
