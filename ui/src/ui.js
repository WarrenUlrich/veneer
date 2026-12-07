// <api>/ui/core: Solid's way to make UI, over veneer-ui's element tree (veneer/ui/src/lib.rs).
//
// A component runs once; what reads a signal (a getter the TSX compiler made of a JSX expression,
// veneer/js/src/typescript.rs) runs again when the signal changes, and changes only its own part
// of the tree. Plain JS, served to every runtime as `<api>/ui/core`, which `<api>/ui` exports with
// the host's components (`<api>/ui/kit`) and `<api>/ui/jsx-runtime` with the JSX functions; their
// types are ui.d.ts. `./host` is the host's: `log`, and `get` and `set` for `stored`.
import * as el from "../elements";
import * as host from "./host";

// ---- Reactivity: signals, computations (effects and memos), owners. ----

/** The computation reading signals now, and the owner new computations and cleanups go to. */
let Listener = null;
let Owner = null;
let Batching = 0;
let Flushing = false;
const Memos = new Set();
const Effects = new Set();

function report(error) {
  host.log(`ui: ${error && error.stack ? `${error}\n${error.stack}` : error}`);
}

class Computation {
  constructor(fn, memo, value, equals) {
    this.fn = fn;
    this.memo = memo;
    this.value = value;
    this.equals = equals;
    this.sources = new Set();
    this.observers = new Set();
    this.owned = [];
    this.cleanups = [];
    this.owner = Owner;
    this.disposed = false;
    if (Owner) Owner.owned.push(this);
  }
}

function clean(node) {
  for (const owned of node.owned.splice(0)) dispose(owned);
  for (const cleanup of node.cleanups.splice(0)) {
    try {
      cleanup();
    } catch (error) {
      report(error);
    }
  }
  if (node.sources) {
    for (const source of node.sources) source.observers.delete(node);
    node.sources.clear();
  }
}

function dispose(node) {
  clean(node);
  node.disposed = true;
  Memos.delete(node);
  Effects.delete(node);
}

function run(computation, first) {
  if (computation.disposed) return;
  clean(computation);
  const listener = Listener;
  const owner = Owner;
  Listener = computation;
  Owner = computation;
  try {
    const value = computation.fn(computation.value);
    if (!computation.memo || first) computation.value = value;
    else if (!computation.equals(computation.value, value)) {
      computation.value = value;
      changed(computation);
    }
  } catch (error) {
    report(error);
  } finally {
    Listener = listener;
    Owner = owner;
  }
}

function read(source) {
  if (Listener && !Listener.disposed) {
    source.observers.add(Listener);
    Listener.sources.add(source);
  }
  return source.value;
}

function changed(source) {
  for (const observer of source.observers) (observer.memo ? Memos : Effects).add(observer);
  if (!Batching) flush();
}

/** Runs what changed: memos first, so effects read them up to date. */
function flush() {
  if (Flushing) return;
  Flushing = true;
  try {
    for (;;) {
      const next = Memos.values().next().value ?? Effects.values().next().value;
      if (!next) break;
      runTop(next);
    }
  } finally {
    Flushing = false;
  }
}

/**
 * Updates `computation` after its owners, top down, each after the memos it reads: a `Show`'s
 * branch hidden by the change is disposed with all it made before any of that runs on the value
 * that hid it.
 */
function runTop(computation) {
  const chain = [];
  for (let node = computation; node; node = node.owner) chain.unshift(node);
  for (const node of chain) {
    if (node.disposed) return;
    for (const source of node.sources ?? []) update(source);
    update(node);
  }
}

/** Runs `computation` if it's waiting to, after the memos it reads that are waiting too. */
function update(computation) {
  if (!Memos.has(computation) && !Effects.has(computation)) return;
  for (const source of computation.sources) update(source);
  if (!Memos.has(computation) && !Effects.has(computation)) return;
  Memos.delete(computation);
  Effects.delete(computation);
  run(computation);
}

function equality(options) {
  return options && options.equals === false ? () => false : (options && options.equals) || Object.is;
}

export function createSignal(value, options) {
  const signal = { value, observers: new Set(), equals: equality(options) };
  const get = () => read(signal);
  const set = (next) => {
    if (typeof next === "function") next = next(signal.value);
    if (!signal.equals(signal.value, next)) {
      signal.value = next;
      changed(signal);
    }
    return next;
  };
  return [get, set];
}

export function createEffect(fn, value) {
  run(new Computation(fn, false, value), true);
}

export const createRenderEffect = createEffect;

export function createMemo(fn, value, options) {
  const memo = new Computation(fn, true, value, equality(options));
  run(memo, true);
  return () => read(memo);
}

export function createRoot(fn) {
  const root = { owned: [], cleanups: [], owner: Owner };
  const listener = Listener;
  const owner = Owner;
  Listener = null;
  Owner = root;
  try {
    return fn(() => dispose(root));
  } finally {
    Listener = listener;
    Owner = owner;
  }
}

export function onCleanup(fn) {
  if (Owner) Owner.cleanups.push(fn);
  return fn;
}

export function onMount(fn) {
  createEffect(() => untrack(fn));
}

export function untrack(fn) {
  const listener = Listener;
  Listener = null;
  try {
    return fn();
  } finally {
    Listener = listener;
  }
}

export function batch(fn) {
  Batching++;
  try {
    return fn();
  } finally {
    if (--Batching === 0) flush();
  }
}

/** Each `live` value's reader, which the host runs as it ticks the UI. */
const Live = new Set();

/** A value `read` from the game (or anything outside signals), read again as the host ticks the UI. */
export function live(read, options) {
  const [value, set] = createSignal(undefined, options);
  let failed = false;
  const poll = () => {
    try {
      const next = untrack(read);
      set(() => next);
      failed = false;
    } catch (error) {
      // Said once until it reads again.
      if (!failed) report(error);
      failed = true;
    }
  };
  poll();
  Live.add(poll);
  onCleanup(() => Live.delete(poll));
  return value;
}

/** A signal whose value the host keeps for the running script across restarts and reloads, by `key`. */
export function stored(key, initial, options) {
  const kept = host.get(key);
  const [value, set] = createSignal(kept === undefined ? initial : kept, options);
  const keep = (next) => {
    const value = set(next);
    host.set(key, value);
    return value;
  };
  return [value, keep];
}

globalThis.__veneerUiTick = () => {
  if (Live.size) batch(() => Live.forEach((poll) => poll()));
};

// ---- Control flow. ----

export function Show(props) {
  const shown = createMemo(() => props.when, undefined, { equals: (a, b) => !a === !b });
  return createMemo(() => {
    const when = shown();
    if (!when) return props.fallback;
    const children = props.children;
    // A function child gets a getter of `when`'s value, which follows it.
    return typeof children === "function" && children.length > 0 ? untrack(() => children(() => props.when)) : children;
  });
}

/** A row per item of `each`, made once per item (told apart by `by(item)`, else by the item itself). */
export function For(props) {
  let rows = new Map();
  onCleanup(() => {
    for (const row of rows.values()) row.dispose();
  });
  return createMemo(() => {
    const items = props.each || [];
    const by = props.by;
    const next = new Map();
    const shown = [];
    untrack(() => {
      items.forEach((item, index) => {
        let id = by ? by(item, index) : item;
        while (next.has(id)) id = [id];
        let row = rows.get(id);
        if (row) {
          rows.delete(id);
          row.setIndex(index);
        } else {
          row = createRoot((dispose) => {
            const [at, setIndex] = createSignal(index);
            return { dispose, setIndex, value: props.children(item, at) };
          });
        }
        next.set(id, row);
        shown.push(row.value);
      });
    });
    for (const row of rows.values()) row.dispose();
    rows = next;
    return shown;
  });
}

const MATCH = Symbol("match");

export function Match(props) {
  return { [MATCH]: true, props };
}

/** The first `Match` whose `when` holds, else `fallback`. */
export function Switch(props) {
  const cases = untrack(() => {
    const children = props.children;
    return (Array.isArray(children) ? children : [children]).map((child) => (typeof child === "function" ? child() : child)).filter((child) => child && child[MATCH]);
  });
  const chosen = createMemo(() => cases.findIndex((match) => match.props.when));
  return createMemo(() => {
    const index = chosen();
    return index < 0 ? props.fallback : cases[index].props.children;
  });
}

// ---- The JSX runtime: elements, their props, their children. ----

const REACTIVE = Symbol("reactive");
globalThis.__veneerReactive = (fn) => {
  fn[REACTIVE] = true;
  return fn;
};

class Element {
  constructor(id, tag) {
    this.id = id;
    this.tag = tag;
  }
}

class Text {
  constructor(id, text) {
    this.id = id;
    this.text = text;
  }
}

/** Each element's handlers, by event. */
const Handlers = new Map();

export function Fragment(props) {
  return props.children;
}

export function jsx(type, props) {
  if (typeof type === "function") return component(type, props || {});
  return element(type, props || {});
}

export const jsxs = jsx;

function component(Component, props) {
  for (const key of Object.keys(props)) {
    const value = props[key];
    if (typeof value === "function" && value[REACTIVE]) Object.defineProperty(props, key, { get: value, enumerable: true, configurable: true });
  }
  return untrack(() => Component(props));
}

function element(tag, props) {
  const id = el.create(tag);
  const node = new Element(id, tag);
  onCleanup(() => {
    Handlers.delete(id);
    el.free(id);
  });
  for (const key of Object.keys(props)) {
    const value = props[key];
    if (key === "children") continue;
    if (key === "ref") {
      if (typeof value === "function") value(node);
    } else if (/^on[A-Z]/.test(key)) {
      const name = key.slice(2).toLowerCase();
      let handlers = Handlers.get(id);
      if (!handlers) Handlers.set(id, (handlers = {}));
      handlers[name] = value;
      el.listen(id, name, typeof value === "function");
    } else if (typeof value === "function" && value[REACTIVE]) {
      createRenderEffect(() => el.set(id, key, value()));
    } else if (value !== undefined) {
      el.set(id, key, value);
    }
  }
  if (props.children !== undefined) insert(id, props.children);
  return node;
}

function text(content) {
  const node = new Text(el.text(content), content);
  onCleanup(() => el.free(node.id));
  return node;
}

/** Puts `value` (elements, text, arrays of them, or a getter of them) into the element `parent`. */
function insert(parent, value) {
  if (Array.isArray(value)) {
    for (const part of value) insert(parent, part);
  } else if (typeof value === "function") {
    slot(parent, value);
  } else if (value instanceof Element || value instanceof Text) {
    el.insert(parent, value.id);
  } else if (value != null && typeof value !== "boolean") {
    el.insert(parent, text(String(value)).id);
  }
}

/** The parts of `value` in order: elements, text, and getters left to be read. */
function parts(value, out) {
  if (value == null || typeof value === "boolean") return out;
  if (Array.isArray(value)) {
    for (const part of value) parts(part, out);
  } else if (typeof value === "function" || value instanceof Element || value instanceof Text) {
    out.push(value);
  } else {
    out.push(String(value));
  }
  return out;
}

/**
 * A place in `parent` whose elements a getter gives, kept up to date before an empty marker, which
 * goes before `before` when given. A part that's a getter itself (each of a component's children,
 * `For`'s list) is a place of its own, read in an effect of its own, as Solid's are: else what one
 * part read making it again would make the others again too (an input among them, losing its focus).
 */
function slot(parent, getter, before) {
  const marker = el.text("");
  el.insert(parent, marker, before);
  let current = [];
  const own = new Set();
  onCleanup(() => {
    for (const node of current) if (!own.has(node)) el.remove(node.id);
    for (const piece of own) el.free(piece.id);
    el.free(marker);
  });
  createRenderEffect(() => {
    const next = parts(getter(), []);
    // Text changing in place: `{count()}`.
    if (next.length === 1 && typeof next[0] === "string" && current.length === 1 && own.has(current[0])) {
      const piece = current[0];
      if (piece.text !== next[0]) {
        piece.text = next[0];
        el.setText(piece.id, next[0]);
      }
      return;
    }
    const placed = next.map((part) => {
      if (typeof part !== "string") return part;
      const piece = new Text(el.text(part), part);
      own.add(piece);
      return piece;
    });
    const kept = new Set(placed);
    for (const old of current) {
      if (kept.has(old)) continue;
      if (own.delete(old)) el.free(old.id);
      else el.remove(old.id);
    }
    // The places made last time went as this ran again; each getter gets a new one.
    for (const part of placed) {
      if (typeof part === "function") slot(parent, part, marker);
      else el.insert(parent, part.id, marker);
    }
    current = placed.filter((part) => typeof part !== "function");
  });
}

/** Shows `Component` as the running script's or plugin's tree: its `<window>`s float over the game. */
export function mount(Component) {
  return createRoot((dispose) => {
    const root = el.mount();
    insert(root, untrack(() => jsx(Component, {})));
    return dispose;
  });
}

globalThis.__veneerMount = mount;
globalThis.__veneerUiEvent = (id, name, detail) => {
  const handler = Handlers.get(Number(id))?.[name];
  if (handler) batch(() => handler(JSON.parse(detail)));
};
