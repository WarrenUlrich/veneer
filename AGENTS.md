# AGENTS.md

**veneer** is what game tools injected into a game share: the JS binding their
APIs are written in, the `.d.ts` generator, and UI in TSX laid out with taffy
and painted with egui over the game. rsbot (`~/repos/rsbot-rust`, OSRS) and
poe2-assist (`~/repos/poe2-assist`) use it as a git submodule at `veneer/`;
later games will too, and the graphics hooks (OpenGL, DX12) and input
translation are to join it.

Nothing here knows a game: a game gives its names (its API's module name, its
theme, its widgets, its own TypeScript types) as options.

## Crates

```text
js/          veneer-js: the binding over SpiderMonkey (mozjs): values, classes, runtimes, TypeScript, the async driver
js-macros/   veneer-js-macros: its attributes (#[js::module], #[js::class]…)
dts/         veneer-dts: writes a game API's .d.ts from its Rust
ui/          veneer-ui: the element tree, styles, theme, taffy layout, egui painting; ui.js and ui.d.ts
third_party/ mozjs_normalizer_glue (patched: no cbindgen at build time)
```

## A game using it

- Cargo: `js = { package = "veneer-js", path = "veneer/js" }` (the macros
  call it `js`), `veneer-ui`, `veneer-dts` alike; and in the game's workspace
  root, `[patch.crates-io] mozjs_normalizer_glue = { path =
  "veneer/third_party/mozjs_normalizer_glue" }`.
- Runtimes: `RuntimeOptions { api: "rsbot", name: <owner>, … }`. `api` names
  the API's modules (`rsbot`, `rsbot/<namespace>`, TSX's `rsbot/ui`); `name`
  is whose UI elements the runtime makes.
- UI: give every runtime `veneer_ui::NAMESPACE`, the sources
  `veneer_ui::modules(api)`, and two modules of the game's own:
  `<api>/ui/kit` (its components) and `<api>/ui/host` (`log(text)`,
  `get(key)`, `set(key, value)`). Each frame `veneer_ui::show(context, game,
  mounts)`, then hand `take_events()` to their owners' `EVENT` global, call
  `TICK` as the game ticks, and `retain(owners)` as runtimes end. A game's
  look is `set_theme(json, fonts)` over `ui/src/theme.json`; its own elements
  are `add_widget(tag, widget)`; its `.d.ts` takes `veneer_ui::dts(api)` and
  declares its kit and elements in the same modules.

## Build

```sh
nix-shell                                   # SpiderMonkey's Linux build needs it
cargo test                                  # the binding, dts and ui, on Linux
cargo clippy --workspace --all-targets
cargo test --release -p veneer-ui bench_panel_frame -- --ignored --nocapture
```

The first build compiles SpiderMonkey (several minutes; then it's cached).

## Rules

- **Both games build on it.** A change here is checked in each game (its
  clippys, host tests and `tsc`s, per its AGENTS.md) before the game's
  submodule moves to it. Commit here first, then bump the submodule.
- **Style** (the user's, as in the games):
  - Self-documenting code. Comments are rare, one line, and say what the
    code can't. No history in comments or docs.
  - Fewer lines, one way to do each thing: no forwarding wrappers, traits
    with one implementor, or builders where a struct literal works. Delete
    rather than deprecate.
  - Data is data: a theme is JSON, a game's types a table.
- **Commit as you go.** Don't push unless asked.
