
/**
 * UI in TSX, Solid's way: a component runs once, and what reads a signal changes by itself when it
 * does. Elements (`view`, `text`, `button`…) build anything, and the host's own components look like
 * its panels. A `<window>` anywhere in it floats over the game. Elements are made inside
 * components, and go when what made them does.
 *
 * ```tsx
 * import { createSignal, live } from "$api/ui";
 * export function Panel() {
 *   const [count, setCount] = createSignal(0);
 *   return <view style={{ gap: 8 }}>
 *     <text>Clicked {count()} times</text>
 *     <button onClick={() => setCount((n) => n + 1)}>Click</button>
 *   </view>;
 * }
 * ```
 */
declare module "$api/ui" {
  /** An element as JS holds it. */
  export interface UiNode {
    readonly id: number;
    readonly tag: string;
  }
  /** What a component gives: elements, text, lists of them, or a getter of them. */
  export type JSXElement = UiNode | string | number | boolean | null | undefined | JSXElement[] | (() => JSXElement);
  export type Accessor<T> = () => T;
  export type Setter<T> = (value: T | ((previous: T) => T)) => T;
  export type Equals<T> = false | ((previous: T, next: T) => boolean);

  /** A value that what reads it follows: its getter, and its setter (a value, or a function of the old one). */
  export function createSignal<T>(value: T, options?: { equals?: Equals<T> }): [Accessor<T>, Setter<T>];
  /** Runs `fn` now and again whenever a signal it read changes; it gets what it returned last. */
  export function createEffect<T>(fn: (previous: T | undefined) => T, value?: T): void;
  /** A value computed from signals, kept up to date, which what reads it follows. */
  export function createMemo<T>(fn: (previous: T | undefined) => T, value?: T, options?: { equals?: Equals<T> }): Accessor<T>;
  /** Runs `fn` as an owner of its own, which `dispose` ends with everything made in it. */
  export function createRoot<T>(fn: (dispose: () => void) => T): T;
  /** Runs `fn` when what's running now (a component, an effect) is done with. */
  export function onCleanup(fn: () => void): void;
  /** Runs `fn` once, after the component is made. */
  export function onMount(fn: () => void): void;
  /** Runs `fn` without following the signals it reads. */
  export function untrack<T>(fn: () => T): T;
  /** Sets several signals, what follows them running once after. */
  export function batch<T>(fn: () => T): T;
  /**
   * A value `read` from the game (or anything else outside signals), read again each time the host
   * ticks the UI: what reads it follows it. A read that throws keeps the last value, undefined
   * until one succeeds; it's logged once.
   */
  export function live<T>(read: () => T, options?: { equals?: Equals<T> }): Accessor<T>;
  /** A signal whose value the host keeps for the running script across reloads and restarts, by `key`: `initial` until it's first set. */
  export function stored<T>(key: string, initial: T, options?: { equals?: Equals<T> }): [Accessor<T>, Setter<T>];

  /** Its children while `when` holds (given a getter of its value, if they're a function), else `fallback`. */
  export function Show<T>(props: { when: T | undefined | null | false | 0 | ""; fallback?: JSXElement; children?: JSXElement | ((value: Accessor<NonNullable<T>>) => JSXElement) }): JSXElement;
  /** A row per item of `each`, made once per item (told apart by `by`, else by the item itself). */
  export function For<T>(props: { each: readonly T[] | undefined | null; by?: (item: T, index: number) => unknown; children: (item: T, index: Accessor<number>) => JSXElement }): JSXElement;
  /** The first `Match` whose `when` holds, else `fallback`. */
  export function Switch(props: { fallback?: JSXElement; children?: JSXElement }): JSXElement;
  export function Match<T>(props: { when: T | undefined | null | false | 0 | ""; children?: JSXElement }): JSXElement;
  export function Fragment(props: { children?: JSXElement }): JSXElement;
  /** Shows `component` as the running script's or plugin's UI. */
  export function mount(component: () => JSXElement): () => void;

  /** What every element takes. */
  export interface ElementProps {
    style?: Style;
    /** Shown while the pointer rests on it. */
    tooltip?: string;
    disabled?: boolean;
    children?: JSXElement;
    ref?: (node: UiNode) => void;
  }

  /**
   * An element's style: CSS's flexbox and box model in camelCase. Lengths are pixels, or `"50%"`,
   * or `"auto"`; colours CSS hex (`"#rgb"`, `"#rrggbb"`, `"#rrggbbaa"`) or the theme's names:
   * `background`, `surface`, `surface2`, `hover`, `border`, `text`, `muted`, `faint`, `accent`,
   * `danger`, `success`, `warning`, `info`, `white`, `black`, `transparent`, and the game's own.
   */
  export interface Style {
    /** `"flex"` (the default) or `"none"`, which takes it out. */
    display?: "flex" | "none";
    /** `"column"` (the default) or `"row"`. */
    flexDirection?: "row" | "column";
    flexWrap?: "wrap" | "nowrap";
    /** Grows into the room left, as CSS's `flex: 1`. */
    flex?: number;
    flexGrow?: number;
    flexShrink?: number;
    flexBasis?: number | string;
    /** How children sit across: `"stretch"` (the default). */
    alignItems?: "start" | "center" | "end" | "stretch" | "baseline";
    alignSelf?: "start" | "center" | "end" | "stretch" | "baseline";
    /** How children sit along. */
    justifyContent?: "start" | "center" | "end" | "between" | "around" | "evenly";
    /** Room between children. */
    gap?: number;
    /** All sides, `[vertical, horizontal]`, or `[top, right, bottom, left]`. */
    padding?: number | number[];
    margin?: number | number[];
    width?: number | string;
    height?: number | string;
    minWidth?: number | string;
    minHeight?: number | string;
    maxWidth?: number | string;
    maxHeight?: number | string;
    /** `"absolute"` places it by `top`, `right`, `bottom`, `left` in its parent. */
    position?: "relative" | "absolute";
    top?: number | string;
    right?: number | string;
    bottom?: number | string;
    left?: number | string;
    /** `"scroll"`: the wheel scrolls what doesn't fit. */
    overflow?: "visible" | "hidden" | "scroll";
    background?: string;
    /** Text's colour, which its children's text takes too. */
    color?: string;
    /** Text's size in pixels (13 by default), which its children's text takes too. */
    fontSize?: number;
    fontWeight?: 400 | 500 | 600 | "normal" | "medium" | "bold";
    /** `"mono"`, or one of the game's fonts. */
    fontFamily?: string;
    /** Room between letters, in pixels, which its children's text takes too. */
    letterSpacing?: number;
    borderRadius?: number;
    borderWidth?: number;
    borderColor?: string;
    /** How much it and all in it show, 0 to 1. */
    opacity?: number;
    /** A soft shadow under it. */
    shadow?: boolean;
    /** `"none"`: one of a mounted tree's top-level elements the pointer goes through, to the game. */
    pointerEvents?: "auto" | "none";
    /** Laid over the rest while the pointer is over it. */
    hover?: Style;
    /** While it's pressed. */
    active?: Style;
    /** While it's `disabled`. */
    disabled?: Style;
  }
}

declare module "$api/ui/jsx-runtime" {
  import type { ElementProps, JSXElement } from "$api/ui";
  export { Fragment } from "$api/ui";
  export function jsx(type: unknown, props: unknown): JSXElement;
  export const jsxs: typeof jsx;

  export namespace JSX {
    type Element = JSXElement;
    interface ElementChildrenAttribute {
      children: {};
    }
    interface IntrinsicElements {
      /** A box: flexbox, padding, a background. */
      view: ElementProps & { onClick?: () => void };
      /** Rich text: the text in it, each piece in its nearest `text`'s style. */
      text: ElementProps & { onClick?: () => void };
      /** A button, its look by `variant` (`"secondary"` by default). */
      button: ElementProps & { variant?: "primary" | "secondary" | "ghost" | "danger"; onClick?: () => void };
      /** A line of text to type in. */
      input: ElementProps & { value?: string; placeholder?: string; /** Shows the text as dots. */ password?: boolean; onInput?: (event: { value: string }) => void; onSubmit?: (event: { value: string }) => void };
      /** A switch. */
      toggle: ElementProps & { checked?: boolean; onChange?: (event: { checked: boolean }) => void };
      /** A number between `min` and `max` (0 and 1), in steps of `step`. */
      slider: ElementProps & { value?: number; min?: number; max?: number; step?: number; onChange?: (event: { value: number }) => void };
      /** One of `options`, from a list. */
      select: ElementProps & { options: (string | number | { value: unknown; label: string })[]; value?: unknown; onChange?: (event: { value: any }) => void };
      /** A Lucide icon by name (lucide.dev/icons: `"play"`, `"settings"`, `"chevron-right"` …), `size` pixels. */
      icon: ElementProps & { name: string; size?: number };
      /** A window floating over the game, wherever it is in the tree; dragged by its title, folded by its chevron. */
      window: ElementProps & { title?: string; x?: number; y?: number; onClose?: () => void };
      /** Another script's or plugin's own UI, by its owner's name. */
      panel: ElementProps & { of: string };
    }
  }
}
