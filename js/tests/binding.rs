//! The binding layer end to end: a namespace, a class, conversions and the driver in a runtime.

extern crate veneer_js as js;

use std::{
    cell::Cell,
    future::poll_fn,
    task::Poll,
    time::{Duration, Instant},
};

use js::{function::Opt, Ctx, Exception, FromJs, IntoJs, Result, Runtime, RuntimeOptions, Value};

thread_local! {
    static VOLUME: Cell<i32> = const { Cell::new(5) };
    static TICK: Cell<u32> = const { Cell::new(0) };
}

/// Waits for the test's next tick, as the host's cycle gate waits for the next engine cycle.
async fn next_tick() {
    let start = TICK.get();
    poll_fn(|_| if TICK.get() > start { Poll::Ready(()) } else { Poll::Pending }).await
}

#[derive(Clone, Debug, IntoJs, FromJs)]
#[js(rename_all = "camelCase")]
pub struct Point {
    pub x: i32,
    pub y_up: i32,
    pub label: Option<String>,
}

#[derive(Clone)]
#[js::class]
pub struct Counter {
    start: i32,
}

#[js::methods(rename_all = "camelCase")]
impl Counter {
    /// Its start.
    pub fn start_value(&self) -> i32 {
        self.start
    }

    pub fn plus(&self, n: Opt<i32>) -> i32 {
        self.start + n.0.unwrap_or(1)
    }

    #[js(method)]
    pub fn gone(&self, ctx: Ctx<'_>) -> Result<i32> {
        let exception = Exception::from_message(ctx, "Counter 7 is gone")?;
        exception.set("code", "gone")?;
        Err(exception.throw())
    }

    pub async fn later(&self) -> i32 {
        next_tick().await;
        self.start * 2
    }
}

/// A set of methods every class implementing it gets.
#[js::methods(rename_all = "camelCase")]
pub trait Located {
    fn spot(&self) -> Spot;

    fn get_x(&self) -> i32 {
        self.spot().x
    }
}

/// Two more, with `Located`'s.
#[js::methods(rename_all = "camelCase", extends(Located))]
pub trait Named: Located {
    fn get_name(&self) -> String;

    fn describe(&self) -> String {
        format!("{} at {}", self.get_name(), self.get_x())
    }
}

#[derive(Clone)]
#[js::class(rename = "NPC")]
pub struct Npc {
    name: String,
}

impl Located for Npc {
    fn spot(&self) -> Spot {
        Spot { x: 7, y: 8, z: 0 }
    }
}

impl Named for Npc {
    fn get_name(&self) -> String {
        self.name.clone()
    }
}

#[js::methods(rename_all = "camelCase", implements(Named))]
impl Npc {
    pub fn get_id(&self) -> i32 {
        3
    }
}

/// A value class: data with methods, made with `new`.
#[derive(Clone, Copy, Debug, PartialEq)]
#[js::class(value)]
pub struct Spot {
    pub x: i32,
    pub y: i32,
    #[js(default)]
    pub z: i32,
}

#[js::methods(rename_all = "camelCase")]
impl Spot {
    #[js(constructor)]
    pub fn new(x: Opt<i32>, y: Opt<i32>, z: Opt<i32>) -> Spot {
        Spot { x: x.0.unwrap_or(0), y: y.0.unwrap_or(0), z: z.0.unwrap_or(0) }
    }

    #[js(static)]
    pub fn origin() -> Spot {
        Spot { x: 0, y: 0, z: 0 }
    }

    pub fn translate(&self, dx: i32, dy: i32) -> Spot {
        Spot { x: self.x + dx, y: self.y + dy, z: self.z }
    }
}

#[js::enumeration]
#[allow(non_camel_case_types, clippy::upper_case_acronyms)]
pub enum Stat {
    ATTACK,
    DEFENCE,
    #[js(rename = "HIT_POINTS")]
    HITPOINTS,
}

#[js::methods(rename_all = "camelCase")]
impl Stat {
    pub fn get_display_name(&self) -> &'static str {
        match self {
            Stat::ATTACK => "Attack",
            Stat::DEFENCE => "Defence",
            Stat::HITPOINTS => "Hitpoints",
        }
    }

    #[js(static)]
    pub fn for_name(name: String) -> Option<Stat> {
        [Stat::ATTACK, Stat::DEFENCE, Stat::HITPOINTS].into_iter().find(|stat| stat.get_display_name() == name)
    }
}

/// A name-only enum: a string in JS.
#[js::union]
pub enum Side {
    #[js(rename = "MINE")]
    Mine,
    #[js(rename = "THEIRS")]
    Theirs,
}

/// A handle for something with an identity: one object per key.
#[derive(Clone)]
#[js::class(keyed)]
pub struct Slot {
    n: i32,
}

impl js::Keyed for Slot {
    type Key = i32;
    fn key(&self) -> Option<i32> {
        Some(self.n)
    }
}

#[js::methods(rename_all = "camelCase")]
impl Slot {
    pub fn get_n(&self) -> i32 {
        self.n
    }
}

/// Statics a namespace takes, as containers share theirs.
#[js::methods(rename_all = "camelCase")]
pub trait Shelf {
    #[js(skip)]
    fn size() -> i32;

    fn capacity() -> i32 {
        Self::size()
    }

    fn is_full(count: i32) -> bool {
        count >= Self::size()
    }

    /// Hidden by the namespace's own `add`.
    fn add(_a: f64, _b: f64) -> f64 {
        -1.0
    }

    async fn later() -> i32 {
        next_tick().await;
        Self::size()
    }
}

impl Shelf for js_api {
    fn size() -> i32 {
        28
    }
}

#[js::module(rename = "Api", rename_vars = "camelCase", implements(Shelf))]
pub mod api {
    use super::{next_tick, Counter, Npc, Point, Slot, Stat};
    use js::{function::Rest, Ctx, Function, MaybePromise, Result, Value};

    pub const ANSWER_VALUE: i32 = 42;

    #[js::function]
    pub fn add(a: f64, b: f64) -> f64 {
        a + b
    }

    #[js::function]
    pub fn sum(values: Rest<f64>) -> f64 {
        values.0.iter().sum()
    }

    #[js::function]
    pub fn moved(point: Point) -> Point {
        Point { x: point.x + 1, y_up: point.y_up, label: Some("moved".to_owned()) }
    }

    #[js::function]
    pub fn counter(start: i32) -> Counter {
        Counter { start }
    }

    /// The bytes, each doubled, and the runtime's name.
    #[js::function]
    pub fn doubled(ctx: Ctx<'_>, bytes: js::Bytes) -> (js::Bytes, String) {
        (js::Bytes(bytes.iter().map(|byte| byte.wrapping_mul(2)).collect()), ctx.runtime_name())
    }

    #[js::function]
    pub fn start_of(counter: Counter) -> i32 {
        counter.start
    }

    #[js::function]
    pub async fn wait_ticks(n: u32) -> u32 {
        for _ in 0..n {
            next_tick().await;
        }
        n
    }

    /// Calls `f` with a value and `this`, then awaits what it gives each tick for `ticks`.
    #[js::function]
    pub async fn call_back<'js>(ctx: Ctx<'js>, f: Function<'js>, ticks: u32) -> Result<Vec<Value<'js>>> {
        let mut seen = Vec::new();
        for tick in 0..ticks {
            next_tick().await;
            let answer: MaybePromise = f.call((js::function::This(tick), tick))?;
            seen.push(answer.into_future::<Value>().await?);
        }
        let _ = ctx;
        Ok(seen)
    }

    #[js::function]
    pub fn npc(name: String) -> Npc {
        Npc { name }
    }

    #[js::function]
    pub fn slot(n: i32) -> Slot {
        Slot { n }
    }

    #[js::function]
    pub fn other(side: super::Side) -> super::Side {
        match side {
            super::Side::Mine => super::Side::Theirs,
            super::Side::Theirs => super::Side::Mine,
        }
    }

    #[js::function]
    pub fn best() -> Stat {
        Stat::DEFENCE
    }

    #[js::function]
    pub fn missing() -> Option<i32> {
        None
    }

    #[js::function]
    pub fn get_volume() -> i32 {
        super::VOLUME.get()
    }

    #[js::function]
    pub fn set_volume(volume: i32) {
        super::VOLUME.set(volume);
    }

    #[js::function]
    pub fn closure<'js>(ctx: Ctx<'js>, base: i32) -> Result<Function<'js>> {
        Function::new(ctx, move |n: js::function::Opt<i32>| base + n.0.unwrap_or(0))?.with_name("plusBase")
    }
}

#[js::module]
pub mod classes {}

/// The classes, exported at the top level as the API's are.
fn classes() -> Vec<js::Export> {
    vec![js::Export::of::<Npc>(), js::Export::of::<Spot>(), js::Export::of::<Stat>()]
}

fn runtime(code: &str) -> Runtime {
    let mut runtime = Runtime::new(RuntimeOptions {
        api: "app",
        name: "test".to_owned(),
        namespaces: vec![js::namespace::<js_api>(), ("classes", classes)],
        sources: vec![("app".to_owned(), "export { default as api } from \"app/Api\";\nexport * from \"app/classes\";\n".to_owned()), ("test.js".to_owned(), code.to_owned())],
        root: None,
        heap_limit: 64 << 20,
    })
    .expect("a runtime");
    runtime.evaluate("main", "import * as test from \"test.js\";\nglobalThis.done = test.main();\ndone.catch(() => {});\n").expect("evaluated");
    runtime
}

/// Ticks until `done` settles; what it gave, as JSON or the error's stack.
fn run(runtime: &mut Runtime, ticks: u32) -> std::result::Result<String, String> {
    for _ in 0..ticks {
        TICK.set(TICK.get() + 1);
        runtime.poll()?;
        let state = runtime.with(|ctx| {
            let done: js::Promise = ctx.globals().get("done").unwrap();
            done.result::<Value>().map(|result| match result {
                Ok(value) => Ok(ctx.json_stringify(value).unwrap().map(|text| text.to_string().unwrap()).unwrap_or_default()),
                Err(_) => {
                    let caught = ctx.catch();
                    Err(caught.as_object().cloned().and_then(Exception::from_object).map_or_else(|| format!("{caught:?}"), |exception| exception.to_string()))
                }
            })
        });
        if let Some(result) = state {
            return result;
        }
    }
    Err("still running".to_owned())
}

#[test]
fn functions_constants_and_plain_objects() {
    let mut runtime = runtime(
        "import { api } from \"app\";\n\
         export async function main() { return [api.add(1, 2), api.sum(1, 2, 3), api.ANSWER_VALUE, api.moved({ x: 1, yUp: 2 })]; }\n",
    );
    assert_eq!(run(&mut runtime, 3).unwrap(), "[3,6,42,{\"x\":2,\"yUp\":2,\"label\":\"moved\"}]");
}

#[test]
fn classes_have_getters_and_methods_and_come_back() {
    let mut runtime = runtime(
        "import { api } from \"app\";\n\
         export async function main() {\n\
           const c = api.counter(5);\n\
           let caught;\n\
           try { c.gone(); } catch (error) { caught = `${error instanceof Error} ${error.code} ${error.message}`; }\n\
           return [c.startValue, c.plus(), c.plus(10), api.startOf(c), c instanceof Object, caught, await c.later()];\n\
         }\n",
    );
    assert_eq!(run(&mut runtime, 5).unwrap(), "[5,6,15,5,true,\"true gone Counter 7 is gone\",10]");
}

#[test]
fn values_rust_holds_survive_nursery_collections() {
    // The class's prototype, kept by Rust, is made in the nursery; the garbage made before the next
    // instance forces nursery collections, which move it (a minor GC traces no embedder roots: only
    // the write barriers tell it where Rust keeps one).
    let mut runtime = runtime(
        "import { api } from \"app\";\n\
         export async function main() {\n\
           const before = api.counter(1).plus();\n\
           let junk; for (let i = 0; i < 3e6; i++) junk = { i, s: 'x' + i };\n\
           return [before, api.counter(2).plus(), api.counter(3).startValue];\n\
         }\n",
    );
    assert_eq!(run(&mut runtime, 3).unwrap(), "[2,3,3]");
}

#[test]
fn async_functions_settle_on_later_polls() {
    let mut runtime = runtime("import { api } from \"app\";\nexport async function main() { return await api.waitTicks(3); }\n");
    assert_eq!(run(&mut runtime, 2).unwrap_err(), "still running");
    assert_eq!(run(&mut runtime, 3).unwrap(), "3");
}

#[test]
fn futures_call_js_between_awaits() {
    let mut runtime = runtime(
        "import { api } from \"app\";\n\
         export async function main() { return await api.callBack(async function (n) { await null; return [this, n * 10]; }, 3); }\n",
    );
    assert_eq!(run(&mut runtime, 10).unwrap(), "[[0,0],[1,10],[2,20]]");
}

#[test]
fn closures_are_functions() {
    let mut runtime = runtime("import { api } from \"app\";\nexport async function main() { const f = api.closure(100); return [f.name, f(5), f()]; }\n");
    assert_eq!(run(&mut runtime, 2).unwrap(), "[\"plusBase\",105,100]");
}

#[test]
fn errors_have_stacks_and_bad_arguments_throw() {
    let mut runtime = runtime("import { api } from \"app\";\nexport async function main() { api.moved({ x: \"one\" }); }\n");
    let error = run(&mut runtime, 2).unwrap_err();
    assert!(error.starts_with("Error: Error converting from js 'string' into type 'i32'"), "{error}");
    assert!(error.contains("script:/test.js"), "{error}");
}

#[test]
fn bytes_are_uint8_arrays_and_the_runtime_knows_its_name() {
    let mut runtime = runtime(
        "import { api } from \"app\";\n\
         export async function main() { const [bytes, name] = api.doubled(new Uint8Array([1, 2, 200])); return [bytes instanceof Uint8Array, Array.from(bytes), name]; }\n",
    );
    assert_eq!(run(&mut runtime, 2).unwrap(), "[true,[2,4,144],\"test\"]");
}

#[test]
fn the_hosts_own_modules_import_each_other_relatively_and_decorators_have_their_helper() {
    let sources = [
        ("app", "export * from \"./ui\";\n"),
        ("app/ui", "export { mark } from \"./ui/core\";\n"),
        ("app/ui/core", "import Api, { ANSWER_VALUE } from \"../Api\";\nexport const mark = [Api.add(1, 1), ANSWER_VALUE];\n"),
        ("test.ts", "import { mark } from \"app\";\nconst named = (value: string) => (target: unknown) => { (target as { label?: string }).label = value; };\n@named(\"decorated\")\nclass Marked {}\nglobalThis.done = [...mark, (Marked as unknown as { label: string }).label];\n"),
    ];
    let mut runtime = Runtime::new(RuntimeOptions {
        api: "app",
        name: "test".to_owned(),
        namespaces: vec![js::namespace::<js_api>()],
        sources: sources.iter().map(|(name, code)| ((*name).to_owned(), (*code).to_owned())).collect(),
        root: None,
        heap_limit: 64 << 20,
    })
    .unwrap();
    runtime.evaluate("main", "import \"test.ts\";").unwrap();
    let done = runtime.with(|ctx| ctx.json_stringify(ctx.globals().get::<_, js::Value>("done").unwrap()).unwrap().unwrap().to_string().unwrap());
    assert_eq!(done, "[2,42,\"decorated\"]");
    // The API's own modules don't reach out of them.
    let mut runtime = Runtime::new(RuntimeOptions { api: "app", name: "test".to_owned(), namespaces: vec![], sources: vec![("app/ui".to_owned(), "import \"../../x.js\";\n".to_owned())], root: None, heap_limit: 64 << 20 }).unwrap();
    assert!(runtime.evaluate("main", "import \"app/ui\";").unwrap_err().contains("there's no module \"../../x.js\""));
}

#[test]
fn modules_that_dont_load_say_why() {
    let mut runtime = Runtime::new(RuntimeOptions { api: "app", name: "test".to_owned(), namespaces: vec![], sources: vec![("bad.js".to_owned(), "this is not js {{".to_owned())], root: None, heap_limit: 64 << 20 }).unwrap();
    let error = runtime.evaluate("main", "import \"bad.js\";").unwrap_err();
    assert!(error.contains("SyntaxError"), "{error}");
}

#[test]
fn files_under_the_root_are_imported_relatively_and_json_with_its_type() {
    let base = std::env::temp_dir().join(format!("veneer-js-root-{}", std::process::id()));
    let root = base.join("root");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(root.join("script/lib")).unwrap();
    std::fs::write(base.join("secret.js"), "export const secret = 1;\n").unwrap();
    std::fs::write(root.join("shared.js"), "export const shared = \"shared\";\n").unwrap();
    std::fs::write(root.join("script/lib/half.js"), "import data from \"../data.json\" with { type: \"json\" };\nexport const half = data.n / 2;\n").unwrap();
    std::fs::write(root.join("script/data.json"), "{ \"n\": 84 }").unwrap();
    let main = "import { half } from \"./lib/half.js\";\nimport { shared } from \"../shared.js\";\nglobalThis.done = [half, shared];\n";
    let options = |code: &str| RuntimeOptions { api: "app", name: "test".to_owned(), namespaces: vec![], sources: vec![("script/script.js".to_owned(), code.to_owned())], root: Some(root.clone()), heap_limit: 64 << 20 };
    let mut runtime = Runtime::new(options(main)).unwrap();
    runtime.evaluate("main", "import \"script/script.js\";").unwrap();
    let done = runtime.with(|ctx| ctx.json_stringify(ctx.globals().get::<_, js::Value>("done").unwrap()).unwrap().unwrap().to_string().unwrap());
    assert_eq!(done, "[42,\"shared\"]");
    assert_eq!(runtime.files().len(), 3, "{:?}", runtime.files());
    for (code, why) in [
        ("import \"./data.json\";", "import it with { type: \"json\" }"),
        ("import \"../../secret.js\";", "there's no module \"../../secret.js\""),
        ("import \"./%2e%2e/%2e%2e/secret.js\";", "there's no module"),
        ("import \"./..%5c..%5csecret.js\";", "there's no module"),
        ("import \"./missing.js\";", "there's no module \"./missing.js\" (imported by script:/script/script.js)"),
    ] {
        let error = Runtime::new(options(code)).unwrap().evaluate("main", "import \"script/script.js\";").unwrap_err();
        assert!(error.contains(why), "{code}: {error}");
    }
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_busy_loop_is_terminated_from_another_thread() {
    let mut runtime = Runtime::new(RuntimeOptions { api: "app", name: "test".to_owned(), namespaces: vec![], sources: vec![], root: None, heap_limit: 64 << 20 }).unwrap();
    let handle = runtime.terminate_handle();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        handle.terminate_execution();
    });
    let started = Instant::now();
    let result = runtime.with(|ctx| ctx.eval::<Value, _>("for (;;) {}").map(drop));
    stopper.join().unwrap();
    assert!(result.is_err());
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    runtime.cancel_termination();
    assert_eq!(runtime.with(|ctx| ctx.eval::<i32, _>("6 * 7")).unwrap(), 42);
}

#[test]
fn a_runaway_allocation_reaches_the_heap_limit_callback() {
    let mut runtime = Runtime::new(RuntimeOptions { api: "app", name: "test".to_owned(), namespaces: vec![], sources: vec![], root: None, heap_limit: 32 << 20 }).unwrap();
    let handle = runtime.terminate_handle();
    let hit = std::rc::Rc::new(Cell::new(false));
    let seen = hit.clone();
    runtime.on_near_heap_limit(move |current, _| {
        seen.set(true);
        handle.terminate_execution();
        current * 2
    });
    let result = runtime.with(|ctx| ctx.eval::<Value, _>("const hoard = []; for (;;) hoard.push(new Array(1 << 16).fill(1));").map(drop));
    assert!(result.is_err());
    assert!(hit.get());
}

#[test]
fn namespaces_take_a_traits_statics_but_keep_their_own() {
    let mut runtime = runtime("import { api } from \"app\";\nexport async function main() { return [api.capacity, api.isFull(30), api.add(1, 2), await api.later()]; }\n");
    assert_eq!(run(&mut runtime, 3).unwrap(), "[28,true,3,28]");
}

#[test]
fn a_namespaces_reads_are_properties_its_setters_write_them_and_it_is_frozen() {
    let mut runtime = runtime(
        "import { api } from \"app\";\n\
         export async function main() {\n\
           const before = api.volume;\n\
           api.volume = 9;\n\
           const fails = (f) => { try { f(); return false; } catch (error) { return error instanceof TypeError; } };\n\
           return [before, api.volume, fails(() => { api.best = 1; }), fails(() => { api.loud = 1; }), Object.isFrozen(api), typeof api.add];\n\
         }\n",
    );
    assert_eq!(run(&mut runtime, 3).unwrap(), "[5,9,true,true,true,\"function\"]");
}

#[test]
fn traits_give_their_methods_to_each_class() {
    let mut runtime = runtime(
        "import { api, NPC } from \"app\";\n\
         export async function main() {\n\
           const npc = api.npc(\"Goblin\");\n\
           let refused;\n\
           try { new NPC(); } catch (error) { refused = error instanceof TypeError; }\n\
           return [npc.name, npc.x, npc.describe, npc.id, npc instanceof NPC, refused, Object.getPrototypeOf(npc) === NPC.prototype];\n\
         }\n",
    );
    assert_eq!(run(&mut runtime, 3).unwrap(), "[\"Goblin\",7,\"Goblin at 7\",3,true,true,true]");
}

#[test]
fn value_classes_are_made_with_new_and_read_from_any_object() {
    let mut runtime = runtime(
        "import { Spot } from \"app\";\n\
         export async function main() {\n\
           const spot = new Spot(3, 4);\n\
           const moved = spot.translate(1, 1);\n\
           const plain = Spot.prototype.translate.call({ x: 10, y: 20 }, 0, 5);\n\
           return [spot, moved instanceof Spot, moved.x, plain, Spot.origin(), Object.keys(spot)];\n\
         }\n",
    );
    assert_eq!(run(&mut runtime, 3).unwrap(), "[{\"x\":3,\"y\":4,\"z\":0},true,4,{\"x\":10,\"y\":25,\"z\":0},{\"x\":0,\"y\":0,\"z\":0},[\"x\",\"y\",\"z\"]]");
}

#[test]
fn enumerations_are_frozen_singletons() {
    let mut runtime = runtime(
        "import { api, Stat } from \"app\";\n\
         export async function main() {\n\
           const best = api.best;\n\
           return [best === Stat.DEFENCE, best.name, best.ordinal, `${Stat.HIT_POINTS}`, best.displayName, Stat.values().map(s => s.name), Stat[\"ATTACK\"] === Stat.ATTACK,\n\
             Object.keys(Stat), Object.isFrozen(Stat), Stat.forName(\"Hitpoints\") === Stat.HIT_POINTS, Stat.forName(\"Magic\") === undefined, \"equals\" in best, best instanceof Stat, api.missing === undefined];\n\
         }\n",
    );
    assert_eq!(
        run(&mut runtime, 3).unwrap(),
        "[true,\"DEFENCE\",1,\"HIT_POINTS\",\"Defence\",[\"ATTACK\",\"DEFENCE\",\"HIT_POINTS\"],true,[\"ATTACK\",\"DEFENCE\",\"HIT_POINTS\"],true,true,true,false,true,true]"
    );
}

#[test]
fn unions_are_strings() {
    let mut runtime = runtime(
        "import { api } from \"app\";\n\
         export async function main() { let refused; try { api.other(\"BOTH\"); } catch (error) { refused = error.message; } return [api.other(\"MINE\"), refused]; }\n",
    );
    assert_eq!(run(&mut runtime, 3).unwrap(), "[\"THEIRS\",\"\\\"BOTH\\\" isn't one of \\\"MINE\\\" | \\\"THEIRS\\\"\"]");
}

#[test]
fn keyed_classes_hand_out_one_object_per_key() {
    let mut runtime = runtime(
        "import { api } from \"app\";\n\
         export async function main() {\n\
           const three = api.slot(3);\n\
           for (let n = 100; n < 400; n++) api.slot(n);\n\
           return [three === api.slot(3), three !== api.slot(4), three.n, api.slot(250).n];\n\
         }\n",
    );
    assert_eq!(run(&mut runtime, 3).unwrap(), "[true,true,3,250]");
}

#[test]
fn values_convert_both_ways() {
    let mut runtime = Runtime::new(RuntimeOptions { api: "app", name: "test".to_owned(), namespaces: vec![], sources: vec![], root: None, heap_limit: 64 << 20 }).unwrap();
    runtime.with(|ctx| {
        let object: js::Object = ctx.eval("({ a: 1, b: 'two', c: [1, 2, 3], d: null })").unwrap();
        assert_eq!(object.get::<_, i32>("a").unwrap(), 1);
        assert_eq!(object.get::<_, String>("b").unwrap(), "two");
        assert_eq!(object.get::<_, Vec<u8>>("c").unwrap(), vec![1, 2, 3]);
        assert_eq!(object.get::<_, Option<i32>>("d").unwrap(), None);
        assert_eq!(object.keys::<String>().collect::<Result<Vec<_>>>().unwrap(), ["a", "b", "c", "d"]);
        let value = (1, "x".to_owned(), vec![true]).into_js(&ctx).unwrap();
        assert_eq!(ctx.json_stringify(value).unwrap().unwrap().to_string().unwrap(), "[1,\"x\",[true]]");
        assert_eq!(<(i32, String)>::from_js(&ctx, ctx.eval("[4, 'y']").unwrap()).unwrap(), (4, "y".to_owned()));
        let coerced: js::Coerced<bool> = ctx.eval("'nonempty'").unwrap();
        assert!(coerced.0);
    });
}
