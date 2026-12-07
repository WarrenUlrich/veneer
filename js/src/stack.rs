//! Stack traces on the TypeScript's own lines: SpiderMonkey runs the JS oxc made from it, so
//! each `name:line:column` of a module compiled from TypeScript is looked up in its source map.

use crate::module::Loader;

/// `stack` with each place in a TypeScript module put back on its source line.
pub(crate) fn original(loader: &Loader, stack: &str) -> String {
    stack.lines().map(|line| place(loader, line).unwrap_or_else(|| line.to_owned())).collect::<Vec<_>>().join("\n")
}

/// The line with its place (`name:line:column`, at its end or before a closing parenthesis) mapped.
fn place(loader: &Loader, line: &str) -> Option<String> {
    let body = line.strip_suffix(')').unwrap_or(line);
    let (rest, column) = body.rsplit_once(':')?;
    let (start, number) = rest.rsplit_once(':')?;
    let name_start = start.rfind(['(', ' ']).map_or(0, |index| index + 1);
    let name = &start[name_start..];
    let (number, column) = (number.parse().ok()?, column.parse().ok()?);
    let (number, column) = loader.original(name, number, column)?;
    let tail = &line[body.len()..];
    Some(format!("{}{name}:{number}:{column}{tail}", &start[..name_start]))
}
