---
title: nsh
description: "The core module: signals, effects, context, mount, design tokens, animation, the environment, gestures, the clipboard, storage, the host channel, keyboard shortcuts, accessibility and the element and style types."
order: 2
---

# nsh

`nsh` is the core module: the reactive API (signals, computed values, effects, context), `mount`, `token`, `setTheme`, the host elements `View`, `Text`, `Scroll` and `Overlay`, [selectable views](#selectable-views), [the safe area and the keyboard](#safe-area-and-keyboard), [animation](#animation), [the device and its environment](#device), [`PanResponder`](#panresponder), the [clipboard](#clipboard), the [photo picker](#picker), [sound](#sound), the [media session](#mediasession), [storage](#storage), the [host channel](#host), [keyboard shortcuts](#keymap), [native components and modules](#nativecomponent-and-nativemodule), [GPU views](#gpuview), [accessibility](#accessibility), and the TypeScript types of elements, styles and events. The reactive graph itself runs natively in Rust; reading a signal is a call into the runtime that costs a few nanoseconds, and only your own closures run in the JavaScript interpreter.

```ts
import { batch, cleanup, computed, context, effect, ErrorBoundary, linkedSignal, Loading, mount, Overlay, Scroll, signal, split, Text, token, untracked, View } from "nsh";
import { Input } from "nsh/base";
```

NSH's reactivity follows the same model as SolidJS: a component function runs **once**, and the parts of the UI that read signals are updated in place when those signals change. There is no re-render of the component and no virtual DOM. See [Reactivity](../docs/reactivity.md) for the guide.

## signal

```ts
function signal<T>(value: T, options?: SignalOptions<T>): Signal<T>;
function signal<T = undefined>(): Signal<T | undefined>;

interface Signal<T> {
  (): T;                              // read (tracked)
  set(value: T): void;                // write
  update(fn: (value: T) => T): void;  // write from the current value
}

interface SignalOptions<T> {
  /** When a new value counts as a change (default `===`); `false`: always. */
  equals?: false | ((previous: T, next: T) => boolean);
}
```

A signal holds a value. Calling it reads the value and, inside a tracking scope (JSX expressions, `computed`, `effect`), subscribes that scope to it. `set` and `update` write it; everything that read it updates.

```tsx
import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

function Counter() {
  const count = signal(0);
  return (
    <View style={{ padding: 24, gap: 12 }}>
      <Text>Count: {count()}</Text>
      <Text onPress={() => count.update((n) => n + 1)}>Add one</Text>
    </View>
  );
}

mount(() => <Window id="main"><Counter /></Window>);
```

By default a write that is `===` to the current value does nothing. Pass `equals: false` to notify on every write (useful when you mutate an object in place and set the same object again), or your own comparison:

```ts
const items = signal<string[]>([], { equals: false });
const point = signal({ x: 0, y: 0 }, { equals: (a, b) => a.x === b.x && a.y === b.y });
```

## computed

```ts
function computed<T>(fn: (previous: T | undefined) => T, options?: SignalOptions<T>): Accessor<T>;

interface Accessor<T> {
  (): T;
}
```

A value derived from signals. `fn` runs again when a signal it read changes; readers of the computed value only update when its result changes (by `equals`, `===` by default). `fn` receives the previous result.

```ts
const first = signal("Ada");
const last = signal("Lovelace");
const full = computed(() => `${first()} ${last()}`);
full(); // "Ada Lovelace"
```

Use `computed` when a derivation is expensive or read in several places. For a cheap expression, a plain function (`const full = () => first() + " " + last()`) is just as reactive.

```ts
function computed<T>(fn: (info: ResourceInfo) => Promise<T>, options?: ResourceOptions<T>): Resource<T>;
```

An `async` function makes a [resource](../docs/reactivity.md#resource) instead: what it reads before its first `await` is its source, a new run aborts the previous one (`info.signal`), and the result has `loading`, `error`, `state`, `refetch` and `mutate`. Only `async` functions are detected; a plain function returning a promise stays a memo. When you give the value's type, give the info's too: `computed<User>(async (info: ResourceInfo) => …)`. Rust: `async_computed(f) -> Resource<T, E>` ([Async computed](../docs/reactivity.md#async-computed)).

## linkedSignal

```ts
function linkedSignal<T>(fn: () => T, options?: SignalOptions<T>): Signal<T>;
```

A signal whose value is `fn()`, computed again when what `fn` reads changes, that can also be set. A value set holds until `fn`'s sources change, then `fn`'s value replaces it. Use it in place of an effect writing a signal, such as a selection that resets when its options change. Rust: `linked_signal(f) -> LinkedSignal<T>` ([linkedSignal](../docs/reactivity.md#linkedsignal)).

```ts
const selected = linkedSignal(() => options()[0]);
```

## effect

```ts
function effect(fn: () => void): void;
```

Runs `fn` after rendering, and again whenever a signal it read changes. Use effects for side effects: logging, timers, talking to native modules. An effect belongs to the component (or effect) it was created in and is disposed with it.

```ts
const query = signal("");
effect(() => {
  console.log("query is now", query());
});
```

To undo something before the effect runs again (or when its component goes away), call [`cleanup`](#cleanup) inside it.

## batch

```ts
function batch<T>(fn: () => T): T;
```

Runs `fn` and applies all its writes together at the end, so readers update once instead of once per write. Returns what `fn` returns.

```ts
batch(() => {
  first.set("Grace");
  last.set("Hopper");
}); // `full` recomputes once
```

## untracked

```ts
function untracked<T>(fn: () => T): T;
```

Runs `fn` without subscribing the current scope to what it reads. Use it to read a signal inside an effect or JSX expression without depending on it.

```ts
effect(() => {
  // Runs again when `query` changes, not when `page` changes.
  search(query(), untracked(() => page()));
});
```

## cleanup

```ts
function cleanup(fn: () => void): void;
```

Registers `fn` to run before the current effect runs again, or when the current component or effect goes away.

```tsx
function Clock() {
  const now = signal(new Date());
  const timer = setInterval(() => now.set(new Date()), 1000);
  cleanup(() => clearInterval(timer));
  return <Text>{now().toLocaleTimeString()}</Text>;
}
```

## context

```ts
function context<T>(defaultValue: T): Context<T>;

interface Context<T> extends Accessor<T> {
  Provider: (props: { value: T; children?: JSX.Element }) => JSX.Element;
}
```

A value a component provides to everything it renders, however deep. Calling the context (`Theme()`) reads the nearest provider's value, or `defaultValue` without one.

```tsx
import { context, mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

const Theme = context<"light" | "dark">("light");

function Label(props: { text: string }) {
  return <Text style={{ color: Theme() === "dark" ? "#fff" : "#000" }}>{props.text}</Text>;
}

function App() {
  const dark = signal(false);
  return (
    <Theme.Provider value={dark() ? "dark" : "light"}>
      <View style={{ flex: 1, padding: 24, backgroundColor: dark() ? "#000" : "#fff" }}>
        <Label text="Hello" />
        <Text onPress={() => dark.update((d) => !d)}>Toggle</Text>
      </View>
    </Theme.Provider>
  );
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
```

## mount

```ts
function mount<P extends object>(app: Component<P>, props?: P): () => void;
```

Renders `app` into the app root and returns a function that removes it. Every app's entry file ends with `mount(App)`.

On the desktops the app root has no surface of its own: it owns the app's state, events and window registry, and its top-level children are `<Window>` scenes. An app declares its windows with `<Window>`. A plain view returned from the app root, or no top-level `<Window>` at all, renders in the implicit first window (`id` `"main"`), as released apps' main window did; a root that declares `<Window>` scenes gets only those. The first window takes nsh.json's [`window`](../modules/nsh-desktop.md#the-app-host-and-the-first-window) launch defaults. Off the desktops (a phone, the web page, an embedded `NshAppView`) `<Window>` shows its content in the one surface, so the same app runs there.

```tsx
import { mount, View } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  return (
    <Window id="main" title="Counter">
      <Counter />
    </Window>
  );
}

mount(App);
```

## split

```ts
function split<T extends object, K extends readonly (keyof T)[]>(
  props: T,
  keys: K,
): [Pick<T, K[number]>, Omit<T, K[number]>];
```

Splits a props object into the props named in `keys` and the rest. Both halves stay reactive: props whose values change are getters, and `split` keeps them as getters. Use it in a component that handles some props itself and passes the others on. Destructuring props (`const { label } = props`) would read them once and lose updates.

```tsx
import { split, Text, View } from "nsh";
import { Input, type InputProps } from "nsh/base";

function LabeledInput(props: InputProps & { label: string }) {
  const [own, rest] = split(props, ["label"]);
  return (
    <View style={{ gap: 4 }}>
      <Text>{own.label}</Text>
      <Input {...rest} />
    </View>
  );
}
```

## ErrorBoundary

```ts
function ErrorBoundary(props: {
  fallback: JSX.Element | ((error: unknown, reset: () => void) => JSX.Element);
  children?: JSX.Element;
}): JSX.Element;
```

Renders its children, or `fallback` once something under them throws: a component's body, a binding, an effect or an event handler. The part that failed is removed and the fallback shows in its place. A function `fallback` is called as `fallback(error, reset)` with the thrown value and `reset`, which renders the children again, whatever parameters it declares; a `fallback` element is shown as it is. A failure goes to the nearest boundary above it, and one in a fallback to the boundary above that. Rust components use `catch_error` ([Error boundaries](../docs/reactivity.md#error-boundaries)).

```tsx
import { ErrorBoundary, Text, View } from "nsh";

function Feed() {
  return (
    <ErrorBoundary
      fallback={(error, reset) => (
        <View>
          <Text>{error instanceof Error ? error.message : String(error)}</Text>
          <Text onPress={reset}>Try again</Text>
        </View>
      )}
    >
      <Posts />
    </ErrorBoundary>
  );
}
```

## Loading

```ts
function Loading(props: {
  fallback?: JSX.Element | (() => JSX.Element);
  children?: JSX.Element;
}): JSX.Element;
```

Renders `fallback` while a resource made under its children has its first load running, then the children. The children are built at once, hidden, so their loads start; once shown they stay shown when a resource loads again. A resource with an initial value does not count, a boundary with no loads shows at once, and a resource counts for the nearest `<Loading>` above it. Rust: `loading(view, fallback)` ([Loading boundaries](../docs/reactivity.md#loading-boundaries)).

```tsx
<Loading fallback={<Text>Loading…</Text>}>
  <Posts />
</Loading>
```

## token

```ts
function token<K extends keyof Tokens>(name: K): Tokens[K];
```

The design token `name` of the app's theme (`"theme"` in `nsh.json`, over shadcn/ui's tokens) in the appearance shown:
a color as `#rrggbbaa`, a length as a number of points, a font as its family name. Names are the theme's CSS variables
without `--` (`primary`, `muted-foreground`, `radius`, `font-mono`, and the app's own, such as `up`). Reading it is
reactive: a component, memo or effect that reads a token runs again when the theme or the appearance changes.
`Tokens` lists the app's tokens with their types; NSH writes it into `.nsh/types/nsh/tokens.d.ts` from the theme. For
classes, name the tokens directly (`bg-primary`, `rounded-(--radius)`): [Theme tokens](../docs/tailwind.md#theme-tokens).

```tsx
import { effect, token } from "nsh";

effect(() => console.log("primary is", token("primary"), "radius", token("radius")));
```

## setTheme

```ts
function setTheme(theme: Theme | null): void;

interface Theme {
  cssVars: {
    theme?: Record<string, string | number>;
    light?: Record<string, string | number>;
    dark?: Record<string, string | number>;
  };
}

// Each section may also hold `syntax`, the colors of code (see Theme tokens):
// { comment?: SyntaxStyle; keyword?: SyntaxStyle; string?: SyntaxStyle; number?: SyntaxStyle;
//   title?: SyntaxStyle; attribute?: SyntaxStyle; type?: SyntaxStyle; operator?: SyntaxStyle }
interface SyntaxStyle {
  color?: string;
  font_style?: "italic" | "normal";
  font_weight?: number;
}
```

Makes `theme` the app's theme while it runs, in place of `"theme"` in `nsh.json`: a theme of the same format, over
shadcn/ui's tokens as the one in `nsh.json` is. It applies at once: `token()` reads the new tokens right after the call,
and the classes naming tokens, `nsh/base` and Rust components' `theme()` follow with the next frame, in both
appearances. An embedding app's [theme overrides](../docs/tailwind.md#theme-tokens) still win over it. `null` gives
back the theme the app was built with.

The theme is read whole: when a value cannot be read (a color NSH does not know, such as `#zz`, `lab()` or
`rgb(255 0 0)garbage`, a `var()`
that names no color or number, an unreadable `calc()`, or a value that is no color in one appearance where the other's is), `setTheme` throws a
`TypeError` that names each one, and the theme shown stays. Values of no kind a token has, such as shadows, are left
out as they are from `nsh.json`'s. Build the new theme from the app's own, so the tokens its classes name keep a value
(`bg-up` when `up` is in `nsh.json`'s theme), and change what differs. Rust: `set_tokens(theme.into())` of an
`nsh_base::Theme` ([Theme tokens](../docs/tailwind.md#theme-tokens)).

```tsx
import { setTheme } from "nsh";
import theme from "./theme.json"; // the file `"theme"` in nsh.json names

// The app's theme with another primary color.
function brand(color: string) {
  const { light, dark } = theme.cssVars;
  setTheme({ cssVars: { ...theme.cssVars, light: { ...light, primary: color }, dark: { ...dark, primary: color } } });
}

brand("#e11d48");
setTheme(null); // the app's theme again
```

## setSnapToWindowMargin

```ts
function setSnapToWindowMargin(points: number): void;
```

Sets how far overlays stay from the window's edges: menus and their submenus, popovers, tooltips, hover cards and popups are placed, flipped and shrunk inside the window's safe area minus this margin, so none touches the edge. The default is 8 points; `0` lets them reach the edges. An overlay's own `margin` prop wins. Rust: `set_snap_to_window_margin(px(points))`.

## appInfo

```ts
function appInfo(): AppInfo;

interface AppInfo {
  readonly id: string | null;
  readonly name: string | null;
  readonly version: string | null;
  readonly build: number | null;
  readonly development: boolean;
}
```

The app as it was built: its id, name, version and build number, and whether it is a development build. A package
reports what `nsh package` and `nsh publish` name and version it as, their `--id`, `--name`, `--version` and `--build`
included, with version `1.0.0` and build `1` where nothing gives them. A signed package reports the id, name, version
and build of its header, the release the device verified, even when its bundle was built with others (a host app that
signs an earlier bundle again under a new build number to roll back); other builds report `nsh.json`'s `"id"`,
`"name"`, `"version"` and `"build"`, `null` where it leaves them out. `nsh run`, `nsh dev`, `nsh test` and `nsh build`
without `--release` make development builds; `nsh package`, `nsh publish` and `nsh build --release` make release
builds. It reads the same on every platform and in any module, at its top level too: the build hands the information
to the runtime before the app's modules run.

`nsh/updater`'s [`shellInfo()`](./nsh-updater.md#shellinfo) reports the installed app's version. Rust code of a Rust
app reads the same with `app_info()` ([The app's version](../docs/device-and-environment.md#the-apps-version)).

```tsx
import { appInfo, Text } from "nsh";

const { version, build, development } = appInfo();

export const About = () => <Text>{`${version} (${build})${development ? " · dev" : ""}`}</Text>;
```

## View, Text, Scroll, Overlay

```ts
function View(props: ViewProps): JSX.Element;
function Text(props: TextProps): JSX.Element;
function Scroll(props: ScrollProps): JSX.Element;
function Overlay(props: OverlayProps): JSX.Element;
```

The host elements `nsh` exports, written as tags: `<View>`, `<Text>`, `<Scroll>`, `<Overlay>` (its
children on top of the window, placed against an anchor: [Overlay](../elements/overlay.md)). The compiler makes the
native view in place for a tag that names one of them through its import (an alias too), so importing them costs
nothing at run time. They are components like any other, so they can also be passed around (`const Tag = inline ? Text : View`).
`nsh` exports the other primitives the same way: [`List`](./nsh-list.md), [`Image`](./nsh-image.md),
[`Canvas`](./nsh-canvas.md), [`WebView`](./nsh-webview.md) and [`Video`](./nsh-video.md), each with its own reference
page. Their props are documented under [Elements](../elements/index.md). The text input, `Input`, comes from
[`nsh/base`](./nsh-base.md#input).

## Safe area and keyboard

CSS's environment variables keep content clear of system UI, in any view's padding and margin
(`padding`, `paddingTop`, ..., the same `margin` keys; Tailwind's `p*` / `m*` arbitrary values; the `Styled` methods
`.p_safe_area()`, `.pt_safe_area_plus(..)`, `.pb_keyboard()`, ... in Rust). Their values are `EnvValue`s:
`env(name)`, `env(name, <length>)`, `calc(env(name) + <length>)` and `calc(<length> + env(name))`.

| Variable | Value |
|---|---|
| `safe-area-inset-top`, `-right`, `-bottom`, `-left` | The insets of the root view the node renders in: the nearest page's (below its header), the nearest dialog's, or else the surface's safe area. See [Safe area](../elements/safe-area.md). |
| `keyboard-inset-height` | The software keyboard's height over the surface, 0 while it is hidden; changes animate natively with the keyboard. See [Keyboard](../elements/keyboard.md). |

```tsx
<View style={{ flex: 1, paddingTop: "env(safe-area-inset-top)", paddingBottom: "env(keyboard-inset-height)" }}>…</View>
```

### safeArea and safeAreaInsets

`safeArea()` is the surface's safe area (`safe_area()` in Rust); `safeAreaInsets()` the insets where a component
renders (`cx.insets()` in Rust), the values of the `safe-area-inset-*` variables. Both are reactive `Edges`
(`{ top, right, bottom, left }` in points). See
[safeArea and safeAreaInsets](../elements/safe-area.md#safearea-and-safeareainsets).

### reservedRegions

`reservedRegions()` lists the parts of the surface the device reserves inside the safe area
(`reserved_regions()` in Rust), as a reactive `readonly ReservedRegion[]`. Each region has a `kind`,
`"division"` where the display divides (a fold) or `"occlusion"` where something covers it (a camera), and
`bounds` in the surface's points, including the margin interactive content keeps from it. The list is empty
where the platform reports none. See
[Reserved regions](../docs/device-and-environment.md#reserved-regions).

### Keyboard and keyboardFrame

`Keyboard.dismiss()` hides the software keyboard (`dismiss_keyboard()` in Rust) and `keyboardFrame()` tells you how
much of the screen it covers (`keyboard_height()` and `keyboard_duration()` in Rust). See
[Hiding the keyboard](../elements/keyboard.md#hiding-the-keyboard) and
[The keyboard's height](../elements/keyboard.md#the-keyboards-height).

## Selectable views

`<View selectable>` (`view().selectable(true)` in Rust) makes the texts inside it select together, as a web page's
do: one selection runs across views, `Text` elements and `TextView`s, in reading order. See
[Text selection](../elements/text-selection.md).

## Animation

The animation API animates on the UI thread. You create an **animated value**, bind it (or values derived from it) to a style property, and start an animation; from then on every frame is computed natively, without running the app's code. A busy engine or JS thread cannot make the animation stutter, and an animation costs the app no work per frame. Rust code uses `animated_value()`, `motion()`, `Animation`, `Spring`, `Timing`, `KeyframeTiming`, `MotionPreset` and `Easing` from `nsh_core::prelude` and binds values with the `.bind_*` methods of elements; TSX imports them from `nsh`.

```tsx tabs
import { Animated, createAnimatedValue, createMotion, motions, Easing, LayoutAnimation, AnimatedNode, AnimatedValue } from "nsh";
```

```rust tabs
use nsh_core::{element::LayoutAnimation, prelude::*}; // animated_value, motion, Animation, Spring, Timing, Keyframe, KeyframeTiming, MotionPreset, MotionSpec, Easing, animate_layout
```

See [Animation](../docs/animation.md) for the guide.

### What an animated value can drive

| Where | Rust | TSX |
|---|---|---|
| `opacity` | `.bind_opacity(&value)` | `style={{ opacity: value }}` |
| `backgroundColor` | `.bind_background(&value.interpolate_colors(&[0.0, 1.0], &[white(), black()]))` | `style={{ backgroundColor: value.interpolate({ inputRange: [0, 1], outputRange: ["#fff", "#000"] }) }}` |
| `borderColor`, `color` | `.bind_border_color(&node)`, `.bind_color(&node)` | The same: a node of colors. `borderColor` colors every side; a `Text`'s `color` colors the whole text |
| `transform` | `.bind_translate_x(&value)`, `.bind_translate_y`, `.bind_scale`, `.bind_rotate` (degrees) | `translateX`, `translateY`, `scale`, `scaleX`, `scaleY`, `rotate`, `rotateX`, `rotateY`, `rotateZ` steps: `transform: [{ translateX: value }]` |
| Scroll position | `.scroll_value(&value)` on a scroll view or a list | `<Scroll scrollValue={value}>` and `<List scrollValue={value}>` write the scroll offset into it each frame |
| Gestures | `.pan_values(Some(&x), Some(&y))`, `.pinch_value(&scale)`, `.rotation_value(&angle)` | `pan={{ x, y }}`, `pinch={{ scale }}`, `rotation={{ angle }}` on any element: the gesture writes the values directly (see [Touch and gestures](../docs/touch-and-gestures.md)) |
| Where views stick | `.sticky().bind_sticky_top(&value)` (`.bind_sticky_left` in a horizontal scroll view), `.bind_sticky_header_offset(&value)` on a list | `style={{ position: "sticky", top: value }}`, `<List stickyHeaderOffset={value}>`: sticky views and headers stick that far from the start of the viewport, following the value every frame |
| Canvas | an animated argument of a painter's call | Any number or color argument of a [canvas](./nsh-canvas.md) drawing call |
| Shader | `.uniform(name, &value)` | A member of a [shader](../elements/shader.md)'s `struct Uniforms`: `uniforms={{ name: value }}` (numbers, or a node of colors for a `vec3f` / `vec4f`) |

Other style properties take plain values; to animate the layout itself (sizes, positions in the flow), use [`LayoutAnimation`](#layoutanimation).

### createAnimatedValue

```ts
function createAnimatedValue(value?: number): AnimatedValue;
```

Creates an animated value starting at `value` (default `0`). Rust: `animated_value(value)`, a `Copy` handle kept by the component that made it.

```tsx tabs
import { mount, Text, View } from "nsh";
import { createAnimatedValue } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  const x = createAnimatedValue(0);
  let right = false;
  const toggle = () => {
    right = !right;
    x.spring(right ? 200 : 0);
  };
  return (
    <View style={{ flex: 1, padding: 24, paddingTop: 48, gap: 16 }}>
      <View style={{ width: 60, height: 60, borderRadius: 12, backgroundColor: "#6366f1", transform: [{ translateX: x }] }} />
      <Text onPress={toggle}>Move</Text>
    </View>
  );
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
```

```rust tabs
use nsh_core::prelude::*;

#[component]
pub fn App() -> impl IntoElement {
    let x = animated_value(0.0);
    let right = stored(false);
    let toggle = move || {
        let to_right = !right.get();
        right.replace(to_right);
        let _ = x.spring(if to_right { 200.0 } else { 0.0 }, Spring::default());
    };
    view()
        .flex_1()
        .p_6()
        .pt_12()
        .gap_4()
        .child(view().size(px(60.0)).rounded(px(12.0)).bg(rgb(0x6366f1)).bind_translate_x(&x))
        .child(text("Move").on_press(toggle))
}
```

> [!NOTE]
> An animated value lives on the UI thread and changes there every frame, so the app reads it asynchronously: `await value.getValue()` (or the `{ value }` that `stop()` resolves with) gives the value at that moment, and in Rust `value.value().await` in a task. Keep the target in a variable or a signal when your code needs it right away, as above. Gesture events report the values at their end (`PanEvent.value`).

### AnimatedValue

```ts
class AnimatedValue extends AnimatedNode {
  constructor(value: number);
  set(value: number): void;
  stop(): Promise<{ value: number }>;
  getValue(): Promise<number>;
  setOffset(offset: number): void;
  flattenOffset(): void;
  extractOffset(): void;
  timing(to: number, options?: { duration?: number; easing?: Easing; delay?: number }): Promise<{ finished: boolean }>;
  spring(to: number, options?: { stiffness?: number; damping?: number; mass?: number; velocity?: number }): Promise<{ finished: boolean }>;
  decay(options?: { velocity?: number; deceleration?: number; clamp?: [number, number]; bounce?: number }): Promise<{ finished: boolean }>;
  keyframes(keyframes: KeyframeValue[], options?: KeyframeTiming): Promise<{ finished: boolean }>;
}
```

| Method | Rust | Description |
|---|---|---|
| `set(value)` | `set(value)` | Jumps to `value`, stopping any running animation. |
| `stop()` | `stop()`, then `value().await` | Stops the running animation where it is; resolves with `{ value }`, the value there. |
| `getValue()` | `value().await` | Resolves with the current value (with its offset), read on the UI thread. |
| `setOffset(offset)` | `set_offset(offset)` | An offset added to the value: bindings see value + offset; `set`, animations and drags move the value. |
| `flattenOffset()` | `flatten_offset()` | Adds the offset to the value and makes it 0. |
| `extractOffset()` | `extract_offset()` | Moves the value into the offset and makes the value 0 (a drag then starts from where the last one ended). |
| `timing(to, options)` | `timing(to, ms, easing)`, `timing_with(to, Timing { … })` | Animates to `to` along an easing curve. `duration` in ms (default 300), `easing` (default `"easeInOut"`), `delay` in ms (default 0). |
| `spring(to, options)` | `spring(to, Spring { … })` | Springs to `to`. `stiffness` (default 170), `damping` (default 26), `mass` (default 1), `velocity` (initial velocity, units per second). |
| `decay(options)` | `decay(velocity, deceleration)`, `decay_within(velocity, deceleration, (min, max), bounce)` | Coasts from `velocity` (units per second) and slows down by `deceleration` per millisecond (default 0.998). Use it after a fling, with the velocity from `onPanEnd`. With `clamp: [min, max]` it stops at a bound, or bounces back from it keeping `bounce` (0..1, default 0) of its speed. |
| `keyframes(frames, options)` | `keyframes(frames, KeyframeTiming)` | Plays [keyframes](#keyframes) as CSS keyframes play: an easing per segment, `iterations` times in `direction`. |

Each animation method returns a promise that resolves with `{ finished }`: `true` when the animation finished, `false` when it was stopped (by `stop`, `set` or another animation of the same value). In Rust it returns an `AnimationEnd`, which a task awaits for the same `bool`.

```tsx tabs
const opacity = createAnimatedValue(1);
const { finished } = await opacity.timing(0, { duration: 200 });
if (finished) visible.set(false);
```

```rust tabs
let opacity = animated_value(1.0);
spawn(async move {
    if opacity.timing(0.0, 200.0, Easing::EaseInOut).await {
        visible.set(false);
    }
});
```

### AnimatedNode

```ts
class AnimatedNode {
  interpolate(config: {
    inputRange: number[];
    outputRange: number[] | string[];
    extrapolate?: Extrapolation;
    extrapolateLeft?: Extrapolation;
    extrapolateRight?: Extrapolation;
    easing?: Easing;
  }): AnimatedNode;
  diffClamp(min: number | AnimatedNode, max: number | AnimatedNode, options?: { snap?: boolean }): AnimatedNode;
  add(b: AnimatedNode | number): AnimatedNode;
  sub(b: AnimatedNode | number): AnimatedNode;
  mul(b: AnimatedNode | number): AnimatedNode;
  div(b: AnimatedNode | number): AnimatedNode;
  mod(b: AnimatedNode | number): AnimatedNode;
}

type Extrapolation = "extend" | "clamp" | "identity";
```

A node of the native animation graph: a `AnimatedValue`, or a value derived from others. Derived nodes are evaluated on the UI thread whenever their inputs change.

| Method | Rust | Description |
|---|---|---|
| `interpolate(config)` | `interpolate(&input, &output)`, `interpolate_colors(&input, &colors)`, `interpolate_with(&input, output, Interpolation { … })` | Maps the input through piecewise ranges. `outputRange` holds numbers, colors (`"#ff0000"`, `"rgba(…)"`) or angles (`"45deg"`, `"1rad"`). Outside `inputRange` it clamps by default; `extrapolate` (or `extrapolateLeft` / `extrapolateRight`) can be `"extend"` (continue the line), `"clamp"` or `"identity"` (pass the input through). `easing` shapes each segment. Rust takes numbers, theme colors (which follow the appearance) and angles as degrees for `bind_rotate`. |
| `diffClamp(min, max, options?)` | `diff_clamp(min, max)`, `diff_clamp_with(min, max, DiffClamp::snapping())` | Follows the input's changes but keeps the result within `min..max`: a header that hides while content scrolls up and comes back as soon as it scrolls down. `snap: true` settles it at the nearer bound in 200 ms when its scroll view comes to rest, at `max` only once the input reached `max`. Either bound can be a number or an animated value. |
| `add`, `sub`, `mul`, `div` | `add`, `sub`, `mul`, `div` | Arithmetic with another node or a constant. |
| `mod(b)` | `modulo(b)` | Modulo, never negative for a positive `b` (keeping angles in 0..360). |

```tsx tabs
const scroll = createAnimatedValue(0);
const header = scroll.diffClamp(0, 44);

<Scroll scrollValue={scroll} style={{ flex: 1 }}>{/* rows */}</Scroll>
<View style={{ height: 44, transform: [{ translateY: header.mul(-1) }] }} />
```

```rust tabs
let scroll_y = animated_value(0.0);
let header = scroll_y.diff_clamp(0.0, 44.0);

view()
    .flex_1()
    .child(scroll().scroll_value(&scroll_y).flex_1() /* rows */)
    .child(view().h(px(44.0)).bind_translate_y(&header.mul(-1.0)))
```

```tsx tabs
const progress = createAnimatedValue(0);
const rotate = progress.interpolate({ inputRange: [0, 1], outputRange: ["0deg", "360deg"] });
const color = progress.interpolate({ inputRange: [0, 0.5, 1], outputRange: ["#22c55e", "#eab308", "#ef4444"] });
```

```rust tabs
let progress = animated_value(0.0);
let rotate = progress.interpolate(&[0.0, 1.0], &[0.0, 360.0]); // degrees, for bind_rotate
let color = progress.interpolate_colors(&[0.0, 0.5, 1.0], &[rgb(0x22c55e), rgb(0xeab308), rgb(0xef4444)]);
```

### Keyframes

```ts
interface Keyframe {
  offset?: number;          // 0..1 of an iteration; missing offsets spread evenly
  value: number | string;   // a number, or an angle ("45deg", "0.5turn") in degrees
  easing?: Easing;          // the segment that starts here
}
type KeyframeValue = number | string | Keyframe;

interface KeyframeTiming {
  duration?: number;        // one iteration, ms (300)
  delay?: number;           // before the first iteration, ms (0)
  easing?: Easing;          // segments without their own (CSS "ease")
  iterations?: number | "infinite";   // 1
  direction?: "normal" | "reverse" | "alternate" | "alternate-reverse";
}
```

`value.keyframes(frames, options)` plays a value through keyframes and resolves with `{ finished }`, whether they finished; `Animated.keyframes(value, { keyframes, ...options })` is the same as a step of a composite. Rust: `value.keyframes(frames, KeyframeTiming)` and `Animation::keyframes(&value, frames, KeyframeTiming)`, with `Keyframe::new(value)` (spread evenly), `Keyframe::at(offset, value)` and `.ease(easing)`, and `KeyframeTiming::new(ms)` with `.delay(ms)`, `.easing(e)`, `.iterations(Some(n))`, `.infinite()` and `.direction(PlaybackDirection::…)`.

They play as CSS keyframes play: an easing shapes one segment (a keyframe's the segment that starts at it, the timing's every other one); offsets missing from keyframes spread evenly, the first at 0 and the last at 1; each iteration starts with a jump to its first keyframe, and without a keyframe at 0 the value goes from where it is; during a `delay` the value holds the first keyframe (CSS `animation-fill-mode: backwards`); backward iterations run the segments backwards with their curves reversed; the value stays where the last iteration leaves it.

```tsx tabs
const y = createAnimatedValue(0);
y.keyframes([0, { offset: 0.3, value: -20, easing: "easeIn" }, 0], { duration: 600, iterations: 3 });
```

```rust tabs
let y = animated_value(0.0);
y.keyframes(
    [Keyframe::new(0.0), Keyframe::at(0.3, -20.0).ease(Easing::EaseIn), Keyframe::new(0.0)],
    KeyframeTiming::new(600.0).iterations(Some(3)),
);
```

### createMotion

```ts
function createMotion(options?: MotionOptions): Motion;

interface MotionOptions extends MotionPlayOptions {
  initial?: { [C in MotionChannel]?: number };   // where channels start (the others at rest)
  enter?: MotionName | MotionSpec;   // start where it starts and play it at once
}

interface MotionPlayOptions extends KeyframeTiming {
  spring?: MotionSpring;             // play each channel on this spring
  ignoreReduceMotion?: boolean;      // play even when the user asks for less motion
}

interface Motion {
  readonly opacity: AnimatedValue;
  readonly translateX: AnimatedValue;
  readonly translateY: AnimatedValue;
  readonly rotate: AnimatedValue;    // degrees
  readonly rotateX: AnimatedValue;
  readonly rotateY: AnimatedValue;
  readonly scale: AnimatedValue;
  readonly scaleX: AnimatedValue;
  readonly scaleY: AnimatedValue;
  readonly style: { opacity: AnimatedValue; transform: MotionTransform };
  readonly transform: MotionTransform;
  play(motion: MotionName | MotionSpec, options?: MotionPlayOptions): Promise<{ finished: boolean }>;
  animation(motion: MotionName | MotionSpec, options?: MotionPlayOptions): CompositeAnimation;
  stop(): void;
  reset(): void;
}
```

Creates a motion: an animated value for each channel of a view's opacity and transform, at rest (opacity and scales 1, the others 0), and motions to play on them natively. Bind it with `style={motion.style}`, or spread `motion.style` or `motion.transform` into a style; the transform applies its translations, then its rotations, then its scales, with `scale` folded into `scaleX` and `scaleY`: 7 of a view's 8 transform steps, which leaves one for yours (`[{ perspective: 600 }, ...motion.transform]` for 3D flips). `initial` sets where channels start (`{ opacity: 0 }`; the others start at rest). With `enter`, the channels it moves start where that motion starts (over `initial`) and it plays at once, with the other options as its timing (`delay`, `duration`, ...). A motion moves opacity and transform only: spreading `motion.style` sets the view's `opacity`, so bind only `motion.transform` to keep an opacity of your own, and move colors with an animated value and `interpolate`. Rust: `motion()`, a `Copy` handle kept by the component that made it, bound with `.bind_motion(&m)`; `motion().entering(spec)` enters.

| Member | Rust (`Motion`) | Description |
|---|---|---|
| `opacity`, `translateX`, ... `scaleY` | `value(MotionChannel::Opacity)`, ... | The channels' animated values. |
| `style`, `transform` | `.bind_motion(&m)` on the element | The bindings. |
| `play(motion, options?)` | `play(spec)`, `play_ignoring_reduce_motion(spec)` | Plays a preset by name or a [`MotionSpec`](#motions) on the channels; a new one interrupts the one playing. `options` change its timing. Resolves with `{ finished }`: `true` when it finished, `false` when something stopped it (`AnimationEnd` in Rust). |
| `animation(motion, options?)` | `animation(spec)` | The same motion as a [`CompositeAnimation`](#animated), not started, to compose: `Animated.stagger(60, cards.map((m) => m.animation("fadeInUp")), { from: "center" })` (Rust: `Animation::stagger_from(60.0, StaggerFrom::Center, cards.iter().map(\|m\| m.animation(MotionPreset::FadeInUp)))`). Reduced motion is decided when it is made. |
| `stop()` | `stop()` | Stops it where it is. |
| `reset()` | `reset()` | Stops it and puts every channel back at rest. |

When the user asks for less motion (`reduceMotion()`), `play`, `animation` and `enter` land where the motion ends at once, without moving, unless `ignoreReduceMotion` is set (on the options or the motion).

```tsx tabs
const card = createMotion({ enter: "fadeInUp", delay: 80 });
<View onPress={() => card.play("pulse")} style={{ width: 120, height: 120, borderRadius: 16, backgroundColor: "#0969da", ...card.style }} />
```

```rust tabs
let card = motion().entering(MotionPreset::FadeInUp.spec().timing(|t| t.delay(80.0)));
view().size(px(120.0)).rounded(px(16.0)).bg(rgb(0x0969da)).bind_motion(&card).on_press(move || {
    card.play(MotionPreset::Pulse);
})
```

### motions

```ts
const motions: Readonly<Record<MotionName, MotionPreset>>;

type MotionChannel = "opacity" | "translateX" | "translateY" | "rotate" | "rotateX" | "rotateY" | "scale" | "scaleX" | "scaleY";

interface MotionSpec extends KeyframeTiming {
  keyframes: { [C in MotionChannel]?: KeyframeValue[] } | MotionFrame[];
  spring?: MotionSpring;
  ignoreReduceMotion?: boolean;
}
type MotionSpring = { stiffness?: number; damping?: number; mass?: number };   // 170, 26, 1
type MotionFrame = { [C in MotionChannel]?: number | string } & { offset?: number; easing?: Easing };

interface MotionPreset extends MotionSpec {
  kind: "enter" | "exit" | "attention" | "loop";
}
```

The ready-made motions as data: `motion.play("shake")` plays `motions.shake`. `MotionName` is one of `fadeIn`, `fadeInUp`, `fadeInDown`, `fadeInLeft`, `fadeInRight`, `zoomIn`, `popIn`, `bounceIn`, `slideInUp`, `slideInDown`, `flipInX`, `flipInY` (enter); `fadeOut`, `fadeOutUp`, `fadeOutDown`, `fadeOutLeft`, `fadeOutRight`, `zoomOut`, `popOut`, `slideOutDown`, `slideOutUp` (exit); `shake`, `headShake`, `wiggle`, `swing`, `pulse`, `heartbeat`, `rubberBand`, `jello`, `tada`, `jump`, `flash` (attention); `spin`, `float`, `breathe`, `sway`, `bob`, `glow` (loop). [Animation](../docs/animation.md#presets) describes each one. Spread a preset to change it: `motion.play({ ...motions.fadeInUp, duration: 600 })`.

A `MotionSpec` is a motion of your own: each channel's keyframes (`{ opacity: [0, 1], translateY: [24, 0] }`), or a list of frames as the Web Animations API writes them (`[{ opacity: 0, translateY: 24 }, { opacity: 1, translateY: 0 }]`, a frame without an offset placed by its position in the list), with the [keyframe timing](#keyframes). Rust: `MotionSpec::new(KeyframeTiming)` with `.values(channel, values)` (spread evenly), `.track(channel, keyframes)` and `.timing(|t| …)`; `MotionPreset::FadeInUp` (or `.spec()`) is a preset, and `MotionChannel` names the channels.

With `spring`, each channel springs from where it is to where its keyframes end, instead of running through them: a motion that interrupts another goes on from the values and velocities that one left, where keyframes start again from their first frame. The first keyframe is still where `enter` starts a view; `delay` waits before the spring starts, `direction: "reverse"` springs to the first keyframe, and the keyframes between, `duration`, `easing` and `iterations` are not used. The stiffness, damping and mass are `Animated.spring`'s (170, 26 and 1 by default). Rust: `.spring(Spring { stiffness, damping, ..Spring::default() })` on the `MotionSpec`. When the user asks for less motion, a sprung motion lands where it ends at once, as any motion does.

```tsx tabs
const spring = { stiffness: 620, damping: 36 };
const sheet = createMotion({ enter: "slideInUp", spring });
// Sent away while it still rises: it turns around from there, keeping its speed.
sheet.play("slideOutDown", { spring });
```

```rust tabs
let spring = Spring { stiffness: 620.0, damping: 36.0, ..Spring::default() };
let sheet = motion().entering(MotionPreset::SlideInUp.spec().spring(spring));
// Sent away while it still rises: it turns around from there, keeping its speed.
let _ = sheet.play(MotionPreset::SlideOutDown.spec().spring(spring));
```

```tsx tabs
card.play({ duration: 400, keyframes: [{ opacity: 0, translateY: 24, easing: "easeOut" }, { opacity: 1, translateY: 0 }] });
```

```rust tabs
let rise = MotionSpec::new(KeyframeTiming::new(400.0))
    .values(MotionChannel::Opacity, [0.0, 1.0])
    .track(MotionChannel::TranslateY, [Keyframe::at(0.0, 24.0).ease(Easing::EaseOut), Keyframe::at(1.0, 0.0)]);
card.play(rise);
```

### Animated

```ts
const Animated: {
  timing(value: AnimatedValue, config: { toValue: number; duration?: number; easing?: Easing; delay?: number }): CompositeAnimation;
  spring(value: AnimatedValue, config: { toValue: number; stiffness?: number; damping?: number; mass?: number; velocity?: number }): CompositeAnimation;
  decay(value: AnimatedValue, config?: { velocity?: number; deceleration?: number; clamp?: [number, number]; bounce?: number }): CompositeAnimation;
  sequence(list: CompositeAnimation[]): CompositeAnimation;
  parallel(list: CompositeAnimation[], config?: { stopTogether?: boolean }): CompositeAnimation;
  stagger(ms: number, list: CompositeAnimation[], config?: { from?: "first" | "last" | "center" | number }): CompositeAnimation;
  delay(ms: number): CompositeAnimation;
  loop(animation: CompositeAnimation, config?: { iterations?: number; resetBeforeIteration?: boolean }): CompositeAnimation;
  keyframes(value: AnimatedValue, config: KeyframeTiming & { keyframes: KeyframeValue[] }): CompositeAnimation;
  add(a: AnimatedNode, b: AnimatedNode | number): AnimatedNode;
  subtract(a: AnimatedNode, b: AnimatedNode | number): AnimatedNode;
  multiply(a: AnimatedNode, b: AnimatedNode | number): AnimatedNode;
  divide(a: AnimatedNode, b: AnimatedNode | number): AnimatedNode;
  modulo(a: AnimatedNode, b: AnimatedNode | number): AnimatedNode;
  diffClamp(a: AnimatedNode, min: number, max: number, options?: { snap?: boolean }): AnimatedNode;
  sampleSpring(config: SpringConfig & { from?: number }, fps?: number): number[];
  sampleDecay(config: DecayConfig & { from?: number }, fps?: number): number[];
};

interface CompositeAnimation {
  start(callback?: (result: { finished: boolean }) => void): Promise<{ finished: boolean }>;
  stop(): void;
  reset(): void;
}
```

`Animated` builds animations out of steps (`timing`, `spring`, `decay`, `sequence`, `parallel`, ...). Nothing runs until `start()`; then the whole tree runs natively, and each step starts on the UI thread at the exact moment the previous one ends (no frame gap, no round trip to the app's code between steps). Rust builds the same tree with `Animation`.

| Function | Rust | Description |
|---|---|---|
| `timing`, `spring`, `decay` | `Animation::timing(&value, to, Timing)`, `Animation::spring(&value, to, Spring)`, `Animation::decay(&value, velocity, deceleration)` | One animation of one value; same options and defaults as the [`AnimatedValue`](#animatedvalue) methods, with the target as `toValue`. |
| `sequence(list)` | `Animation::sequence(list)` | Runs the animations one after another. |
| `parallel(list, { stopTogether })` | `Animation::parallel(list).stop_together(…)` | Runs them at the same time. With `stopTogether` (default `true`), stopping one stops all. |
| `stagger(ms, list, { from })` | `Animation::stagger(ms, list)`, `Animation::stagger_from(ms, StaggerFrom::Center, list)` | Runs them in parallel, each starting `ms` after the previous one, counted from `from`: `"first"` (default), `"last"`, `"center"` (the middle starts at once, the others spread out from it; with an even count both middle items start at once) or an index (`StaggerFrom::First`, `Last`, `Center`, `Index(i)`). |
| `keyframes(value, { keyframes, ...timing })` | `Animation::keyframes(&value, frames, KeyframeTiming)` | A value through [keyframes](#keyframes). |
| `delay(ms)` | `Animation::delay(ms)` | Waits; useful inside `sequence`. |
| `loop(animation, { iterations, resetBeforeIteration })` | `animation.looped(iterations).reset_before_iteration(…)` | Repeats `animation` `iterations` times (forever by default), putting its values back before each run unless `resetBeforeIteration` is `false`. |
| `add`, `subtract`, `multiply`, `divide`, `modulo`, `diffClamp` | the node methods | The same as the [`AnimatedNode`](#animatednode) methods, as functions. |
| `sampleSpring`, `sampleDecay` | `nsh_core::element::sample_spring`, `sample_decay` | A spring's or decay's values one per frame (see [Easing](#easing)). |

`CompositeAnimation`:

| Method | Rust (`Animation`) | Description |
|---|---|---|
| `start(callback?)` | `start()`, an `AnimationEnd` to await | Runs it (again). Resolves, and calls `callback`, once for the whole tree with `{ finished }`: whether it finished rather than being stopped. |
| `stop()` | `stop()` | Stops it where it is. |
| `reset()` | `reset()` | Stops it and puts its values back where they were when it started. |

```tsx tabs
const ys = [0, 1, 2, 3].map(() => createAnimatedValue(0));
const hop = Animated.stagger(
  80,
  ys.map((y) =>
    Animated.sequence([
      Animated.timing(y, { toValue: -36, duration: 220, easing: Easing.out(Easing.quad) }),
      Animated.spring(y, { toValue: 0, stiffness: 300, damping: 12 }),
    ]),
  ),
);
hop.start(({ finished }) => console.log(finished ? "done" : "stopped"));
```

```rust tabs
let ys: Vec<AnimatedValue> = (0..4).map(|_| animated_value(0.0)).collect();
let hop = Animation::stagger(
    80.0,
    ys.iter().map(|y| {
        Animation::sequence([
            Animation::timing(y, -36.0, Timing::new(220.0, Easing::Curve(Curve::Quad, EaseMode::Out))),
            Animation::spring(y, 0.0, Spring { stiffness: 300.0, damping: 12.0, ..Spring::default() }),
        ])
    }),
);
let run = hop.start();
spawn(async move { log::info!("{}", if run.await { "done" } else { "stopped" }) });
```

### Easing

```ts
type Easing =
  | "linear" | "ease" | "easeIn" | "easeOut" | "easeInOut"
  | [number, number, number, number]   // cubic Bézier x1, y1, x2, y2
  | EasingCurve
  | EasingSteps;                     // Easing.steps(…)

const Easing: {
  linear: Easing;
  ease: Easing;
  bezier(x1: number, y1: number, x2: number, y2: number): Easing;
  steps(count: number, position?: "jump-start" | "jump-end" | "jump-none" | "jump-both" | "start" | "end"): EasingSteps;
  in(e: Easing): Easing;
  out(e: Easing): Easing;
  inOut(e: Easing): Easing;
  sample(easing: Easing, count: number): number[];
  quad: EasingCurve;
  cubic: EasingCurve;
  poly(n?: number): EasingCurve;
  sin: EasingCurve;
  circle: EasingCurve;
  exp: EasingCurve;
  elastic(bounciness?: number): EasingCurve;
  back(s?: number): EasingCurve;
  bounce: EasingCurve;
};
```

An easing is data, not a function of the app's: the runtime evaluates it natively. In Rust it is the enum `Easing`: `Linear`, `EaseIn`, `EaseOut`, `EaseInOut`, `Bezier(x1, y1, x2, y2)`, `Steps(count, StepPosition)` and `Curve(curve, mode)`, with a `Curve` (`Quad`, `Cubic`, `Poly(n)`, `Sin`, `Circle`, `Exp`, `Elastic(bounciness)`, `Back(s)`, `Bounce`) and an `EaseMode` (`In`, `Out`, `InOut`). To draw one, `Easing.sample(easing, count)` (Rust: `nsh_core::element::sample_easing`) gives its values at `count` evenly spaced points from 0 to 1; `Animated.sampleSpring` and `Animated.sampleDecay` (`sample_spring`, `sample_decay`) give a spring's or decay's values one per frame (at `fps`, 60 by default) from `from` (0) until it ends. All three come from the native code the animations run. Wherever an `Easing` is accepted in TSX you can pass a name (`"easeOut"`), a cubic Bézier as four numbers, or a curve from the `Easing` object.

| Curve | Rust | Shape |
|---|---|---|
| `quad` | `Curve::Quad` | `t²` |
| `cubic` | `Curve::Cubic` | `t³` |
| `poly(n)` | `Curve::Poly(n)` | `tⁿ` (`n` defaults to 2) |
| `sin` | `Curve::Sin` | Sinusoidal |
| `circle` | `Curve::Circle` | Circular |
| `exp` | `Curve::Exp` | Exponential |
| `elastic(bounciness)` | `Curve::Elastic(bounciness)` | Springy overshoot (`bounciness` defaults to 1) |
| `back(s)` | `Curve::Back(s)` | Pulls back before going; `s` is the overshoot (default 1.70158) |
| `bounce` | `Curve::Bounce` | Bounces at the end |

`Easing.steps(count, position)` is CSS `steps()`: the value jumps between `count` levels instead of moving (a frame-by-frame sprite, a ticking hand). `position` says where the jumps fall: `"jump-end"` (the default, also `"end"`), `"jump-start"` (`"start"`), `"jump-none"` or `"jump-both"`; Rust: `Easing::Steps(count, StepPosition::JumpEnd)`, `JumpStart`, `JumpNone`, `JumpBoth`.

The curves are in their "in" form (slow at the start). `Easing.out(curve)` reverses one, `Easing.inOut(curve)` makes it symmetric, `Easing.in(curve)` keeps it as is; in Rust that is the `EaseMode` of `Easing::Curve`.

```tsx tabs
value.timing(1, { duration: 600, easing: Easing.out(Easing.back()) });
value.timing(1, { easing: Easing.bezier(0.2, 0, 0, 1) });
value.timing(1, { easing: "easeOut" });
```

```rust tabs
let _ = value.timing(1.0, 600.0, Easing::Curve(Curve::Back(1.70158), EaseMode::Out));
let _ = value.timing_with(1.0, Timing { easing: Easing::Bezier(0.2, 0.0, 0.0, 1.0), ..Timing::default() });
let _ = value.timing_with(1.0, Timing { easing: Easing::EaseOut, ..Timing::default() });
```

### LayoutAnimation

```ts
const LayoutAnimation: {
  configureNext(config: LayoutAnimationConfig, onEnd?: () => void): void;
  create(duration: number, type?: LayoutAnimationType, property?: LayoutAnimationProperty): LayoutAnimationConfig;
  Types: { easeInEaseOut; spring; linear; easeIn; easeOut; keyboard };
  Properties: { opacity; scaleXY };
  Presets: { easeInEaseOut: LayoutAnimationConfig; linear: LayoutAnimationConfig; spring: LayoutAnimationConfig };
  easeInEaseOut(onEnd?: () => void): void;
  linear(onEnd?: () => void): void;
  spring(onEnd?: () => void): void;
};

interface LayoutAnimationConfig {
  duration: number;                // ms
  create?: LayoutAnimationAnimation;    // views inserted
  update?: LayoutAnimationAnimation;    // views moved or resized
  delete?: LayoutAnimationAnimation;    // views removed
}

interface LayoutAnimationAnimation {
  type?: "easeInEaseOut" | "spring" | "linear" | "easeIn" | "easeOut" | "keyboard" | "bezier";
  property?: "opacity" | "scaleXY" | "scale";
  duration?: number;
  delay?: number;
  springDamping?: number;          // 0..1, default 0.7: a spring fitted into `duration`
  stiffness?: number;              // a physical spring (default 170): it lasts until it settles
  damping?: number;                // its damping coefficient (default 26)
  mass?: number;                   // its mass (default 1)
  bezier?: [number, number, number, number];
}
```

`LayoutAnimation.configureNext(config)` animates the layout changes of the next commit natively: views that move or resize glide to their new frames, new views appear (fading or scaling in, by `property`) and removed views disappear. Call it right before the state change that changes the layout. Rust: `animate_layout(LayoutAnimation)`, with `nsh_core::element::LayoutAnimation`'s presets or its `create`, `update` and `delete` transitions.

| Member | Rust | Description |
|---|---|---|
| `configureNext(config, onEnd?)` | `animate_layout(config)` | Animates the next commit's changes; `onEnd` runs when done. |
| `create(duration, type?, property?)` | `LayoutAnimation::all(LayoutTransition::new(curve, duration))` | A config using the same curve for all three phases. |
| `Presets.easeInEaseOut` | `LayoutAnimation::EASE_IN_EASE_OUT` | 300 ms, views fading in and out. |
| `Presets.linear` | `LayoutAnimation::LINEAR` | 500 ms at constant speed. |
| `Presets.spring` | `LayoutAnimation::SPRING` | 700 ms; frames spring (damping 0.4), views fade linearly. |
| `easeInEaseOut(onEnd?)`, `linear(onEnd?)`, `spring(onEnd?)` | `animate_layout(LayoutAnimation::…)` | Shorthands for `configureNext(Presets.…)`. |
| `Types`, `Properties` | `LayoutCurve`, `LayoutProperty` | The names, as constants. |

```tsx tabs
const open = signal(false);
const toggle = () => {
  LayoutAnimation.configureNext(LayoutAnimation.Presets.spring);
  open.update((o) => !o);
};

<View>
  <Text onPress={toggle}>Details</Text>
  <If when={open()}>
    <Text>Shown with a spring.</Text>
  </If>
</View>
```

```rust tabs
let open = signal(false);
let toggle = move || {
    animate_layout(LayoutAnimation::SPRING);
    open.update(|o| *o = !*o);
};

view()
    .child(text("Details").on_press(toggle))
    .child(when(move || open.get(), || text("Shown with a spring.")))
```

## Device

The device API tells the app about the device and its environment. Rust code calls the functions of `nsh_core::prelude` (`window()`, `dark()`, `font_scale()`, `locale()`, `locale_settings()`, `lifecycle()`, `os()`, `idiom()`, `pixel_ratio()`, `set_color_scheme()`, ...); TSX imports them from `nsh`. The window size, the color scheme, the font scale, the pixel ratio, the locale, the locale settings and the app state are reactive: read them in a binding (a closure passed to an element in Rust, JSX in TSX), `computed` or `effect`, and what reads them updates when the platform reports a change (rotation, a window resize, switching to dark mode, changing the text size, the language or the region's settings, moving to another time zone, moving to a screen of another density, leaving the app and coming back).

```tsx tabs
import { accentColor, colorScheme, fontScale, lifecycle, locale, localeSettings, openUrl, pixelRatio, platform, setColorScheme, setFontScale, windowSize } from "nsh";
```

```rust tabs
use nsh_core::{
    platform::{Appearance, HourCycle, Idiom, Lifecycle, LocaleSettings, MeasurementSystem, Os, TemperatureUnit, TimeZone, Weekday},
    prelude::*, // window, dark, font_scale, locale, locale_settings, lifecycle, os, idiom, pixel_ratio, set_color_scheme, set_font_scale, ...
};
```

See [Device and environment](../docs/device-and-environment.md) for the guide.

### windowSize

```ts
const windowSize: Accessor<Size>;
```

The size of the surface in points: the window, or the embedded `NshAppView` / `NshView`. On macOS, Windows and Linux it is the content size of the app's primary window, the first of its own windows still open; a window's own size is its [`state()`](./nsh-desktop.md#the-windows-state-and-the-displays)`?.contentBounds`. Reactive. Rust: `window() -> Size<Points>`.

```tsx tabs
const wide = () => windowSize().width >= 600;

<View style={{ flexDirection: wide() ? "row" : "column" }}>{/* ... */}</View>
```

```rust tabs
let wide = move || window().width >= px(600.0);

view().style_when(wide, |s| s.flex_row())
```

### horizontalSizeClass / verticalSizeClass

```ts
export type SizeClass = "compact" | "regular";
const horizontalSizeClass: Accessor<SizeClass>;
const verticalSizeClass: Accessor<SizeClass>;
```

Reactive classifications of the window's horizontal and vertical space. iOS reads the view's UIKit trait collection, following rotation and multitasking; an unspecified trait falls back to the window dimension. Other platforms (including desktops, Android and Web) use width and height respectively: below 600pt is `compact`, at least 600pt is `regular`. The horizontal breakpoint matches DockArea; points correspond to dp on Android and CSS pixels on the web. Readers are notified only when their class changes.

Rust: `horizontal_size_class()` / `vertical_size_class()` return `SizeClass::Compact` or `SizeClass::Regular`, exported from `nsh_core::prelude`.

```tsx
import { horizontalSizeClass, Text } from "nsh";

<Text>{horizontalSizeClass() === "compact" ? "Compact layout" : "Expanded layout"}</Text>
```

### colorScheme

```ts
const colorScheme: Accessor<"light" | "dark">;
```

The appearance shown: the system's, unless the app set its own (`nsh.json` `"appearance"`, [`setColorScheme`](#setcolorscheme)). Reactive. Rust: `dark() -> bool`; theme colors (`AdaptiveColor`) and the `.dark(…)` style variant follow it without reading it. Tailwind's `dark:` variant follows it too (see [Tailwind](../docs/tailwind.md)).

```tsx tabs
const dark = () => colorScheme() === "dark";

<View style={{ flex: 1, backgroundColor: dark() ? "#000" : "#fff" }} />
```

```rust tabs
view().flex_1().bg(move || if dark() { black() } else { white() })
```

### accentColor

```ts
const accentColor: Accessor<string | null>;
```

The accent color the user chose in the system's settings, as `#RRGGBB` in the shade of the appearance shown (it changes with [`colorScheme`](#colorscheme)), or `null` where the system has none. Reactive: it follows the setting live. Rust: `accent_color() -> Option<AdaptiveColor>`, a shade for each appearance, which styles take as they take theme colors.

- macOS: the accent color of System Settings > Appearance, as AppKit draws it in each appearance (`NSColor.controlAccentColor`).
- Windows: the accent color of Settings > Personalization > Colors, in the shades Windows 11's own accent buttons use on light and dark backgrounds.
- Linux: the desktop's `accent-color` through the settings portal (GNOME 47 and later, KDE Plasma), the same in both appearances; `null` without a portal.
- Android: the dynamic colors' primary (Android 12 and later); `null` before.
- Web: the browser's `AccentColor` system color, `null` in browsers without it. A browser may give a color of its own instead of the user's.
- iOS and the terminal have no accent setting: `null`. GPUI reports `null` too.

An app that follows the system's accent keeps its own color for when there is none:

```tsx tabs
<View style={{ borderWidth: 2, borderColor: accentColor() ?? "#2563eb" }} />
```

```rust tabs
view().border_2().border_color(move || accent_color().unwrap_or(AdaptiveColor::rgb(0x2563eb, 0x60a5fa)))
```

### fontScale

```ts
const fontScale: Accessor<number>;
```

The user's preferred text size relative to the default (`1` is the default size; Dynamic Type on iOS, font size on Android), or the text size the embedding app sets in its place, or the app's own while it sets one ([`setFontScale`](#setfontscale)). Reactive. Rust: `font_scale() -> f32`. Text already scales with it unless `allowFontScaling={false}`; read it when other sizes should follow, such as icons next to text.

### locale

```ts
const locale: Accessor<string>;
```

The user's locale as a BCP 47 tag (`"en-US"`, `"zh-Hans-CN"`), or the locale the embedding app sets in its place. Reactive. Rust: `locale() -> Locale` (`locale().as_str()` is the tag). `Intl` formats for it by default; read it to choose the strings of your own translations ([Device and environment](../docs/device-and-environment.md#language-and-region)).

### localeSettings

```ts
const localeSettings: Accessor<LocaleSettings>;

interface LocaleSettings {
  readonly languages: readonly string[];
  readonly timeZone: string;
  readonly hourCycle: "h11" | "h12" | "h23" | "h24";
  readonly shortDatePattern: string;
  readonly firstDayOfWeek: 1 | 2 | 3 | 4 | 5 | 6 | 7;
  readonly measurementSystem: "metric" | "us" | "uk";
  readonly temperatureUnit: "celsius" | "fahrenheit";
}
```

The user's locale settings beside the locale: what the systems keep with the language and region and change
together. Reactive: it changes when any of them does; read one of them in a `computed` to follow it alone. Rust:
`locale_settings() -> LocaleSettings`, with the same fields in snake case (`languages`, `time_zone`, `hour_cycle`,
`short_date_pattern`, `first_day_of_week`, `measurement_system`, `temperature_unit`). The names and values are `Intl`'s, so they pass into its
options as they are ([Device and environment](../docs/device-and-environment.md#locale-settings)):

- `languages`: the preferred languages as BCP 47 tags, most preferred first (`["de-DE", "en-US"]`): the system's list,
  with the embedding app's own language first when it sets one. Never empty. Show the app's text in the first of them
  it has a translation for: the others are its fallbacks. `locale()` is the region format, which can differ (English
  text, German dates). Rust: `Languages` (`iter()`, `first()`, `as_slice()`, each a `Locale`).
- `timeZone`: the device's time zone as the system names it: an IANA name (`"Europe/Berlin"`, `"America/New_York"`),
  `"UTC"`, or an offset zone where the system has one (`"GMT+01:00"` on Android). It changes with the system's setting,
  as when the user travels. `Date`'s local times follow the system's zone, and `Intl` names it the same
  (`Intl.DateTimeFormat().resolvedOptions().timeZone`); read the name to show it, to store it with a date or to give it
  to a time zone library. Rust: `TimeZone` (`as_str()` is the name).
- `hourCycle`: 12- or 24-hour time, as `Intl` names its hour cycles: `"h12"` (`12:30 PM`), `"h23"` (`00:30`), and the
  rarer `"h11"` (`0:30 PM`) and `"h24"` (`24:30`). The system's setting, else the region's. `Intl` writes times in the
  locale's own hour cycle: pass it as its `hourCycle` option to write them as the user reads them. `TimeField`'s and
  `DatePicker`'s `hourCycle` is `"h12"` for `"h11"` and `"h12"`, `"h23"` for the others. Rust: `HourCycle`
  (`twelve_hour()` for AM and PM).
- `shortDatePattern`: how the user writes a short date, as an ICU / CLDR date pattern (Unicode TR 35's field letters:
  `"M/d/yy"`, `"dd.MM.y"`, `"y-MM-dd"`; text in single quotes is literal). The system's short date format with the
  user's change to it on macOS, iOS, Windows and Android; elsewhere the region's (CLDR's for common languages, else
  `"y-MM-dd"`). `Intl`'s `dateStyle: "short"` writes the locale's own: read this to write dates in the order and form
  the user set. Rust: `DatePattern` (`as_str()` is the pattern).
- `firstDayOfWeek`: the day weeks start on, as ISO 8601 numbers days (and `Intl.Locale`'s `firstDay`): 1 for Monday to
  7 for Sunday. A calendar's first column. The system's setting, else the region's (7 in the US, 1 in Germany, 6 in
  Egypt). `Calendar`'s and `DatePicker`'s `firstDayOfWeek` count from 0 for Sunday: pass `firstDayOfWeek % 7`. Rust:
  `Weekday` (`number()`).
- `measurementSystem`: the units of lengths, weights and volumes: `"metric"`, `"us"` (feet, miles, pounds, gallons) or
  `"uk"` (metric, with miles and pints). The system's setting, else the region's. Rust: `MeasurementSystem`.
- `temperatureUnit`: the unit of temperatures: `"celsius"` or `"fahrenheit"`. The system's setting, else the region's
  (Fahrenheit in the US and a few others). Rust: `TemperatureUnit`.

Headless tests have the locale's (it alone as the languages, its region's preferences) in UTC, unless `open` sets
`localeSettings`; their local times stay the machine's.

### lifecycle

```ts
const lifecycle: Accessor<"active" | "inactive" | "background">;
```

Whether the app is in use, in React Native's `AppState` terms: `"active"` in the foreground and taking input, `"inactive"` while visible without the focus (another app or window has it, or the system shows something over it, such as the app switcher or an incoming call), `"background"` while not visible (in the background, minimized, a hidden browser tab, a page the browser keeps in its back / forward cache until the user comes back to it). An app shown inside a native app follows that app's. Reactive. Rust: `lifecycle() -> Lifecycle` (`Lifecycle::Active`, `Inactive`, `Background`).

Read it in an effect to pause work nobody sees and resume it when the app comes back:

```tsx tabs
effect(() => {
  if (lifecycle() === "background") feed.pause();
  else feed.resume();
});
```

```rust tabs
effect(move || {
    if lifecycle() == Lifecycle::Background {
        feed.pause();
    } else {
        feed.resume();
    }
});
```

### wakeCount

```ts
const wakeCount: Accessor<number>;
```

How many times the system woke from sleep while the app ran: 0 at the start, one more after each wake. A sleep may leave `lifecycle()` as it was (a laptop's lid closed and opened with the app in front), while network connections and timers did not live through it. Reactive: an effect that reads it runs again after each wake, where the app checks its connections or opens them again. macOS, Windows and Linux count wakes; on iOS and Android a sleeping device takes the app to the background, which `lifecycle()` reports. Rust: `wake_count() -> u32`.

```tsx tabs
effect(() => {
  if (wakeCount() > 0) feed.reconnect();
});
```

```rust tabs
effect(move || {
    if wake_count() > 0 {
        feed.reconnect();
    }
});
```

### network

```ts
const network: Accessor<NetworkState>;
```

How the device reaches the network now: `online` (false only while the system knows there is no route), the `kind` of link the route takes (`"wifi"`, `"cellular"`, `"wired"`, `"other"`, `"none"` offline, `"unknown"` where the platform does not say, which counts as online), whether that link is `expensive` or `constrained` (Low Data Mode, Data Saver), and on iOS whether the user lets the app use cellular data (`cellularData`: `"unknown"` until the user decides, `"restricted"`, `"notRestricted"`). Reactive: an effect that reads it runs again when the route changes, where a request that failed offline tries again. iOS and macOS follow the system's path monitor, Android its default network, Windows its active internet connection profile, the web `navigator.onLine` and `navigator.connection`; Linux, GPUI and terminals report `"unknown"` ([The network](../docs/device-and-environment.md#the-network)). Rust: `network() -> Network` (`network().online()`, `.kind`, `.expensive`, `.constrained`, `.cellular_data`).

```tsx tabs
effect(() => {
  if (network().online && sync.failedOffline()) sync.retry();
});
```

```rust tabs
effect(move || {
    if network().online() && sync.failed_offline() {
        sync.retry();
    }
});
```

### setColorScheme

```ts
function setColorScheme(scheme: "light" | "dark" | "system"): void;
```

Shows the app in `scheme` whatever the system's appearance, at once: `colorScheme()`, `dark:` classes, the components' theme and the platform's controls (alerts, the status bar's default style) follow it; `"system"` follows the system again. `nsh.json` `"appearance"` sets it from the start. Rust: `set_color_scheme(Appearance::Dark)` (`Appearance::Light`, `Appearance::System`).

### setFontScale

```ts
function setFontScale(scale: number | "system"): void;
```

Shows the app's text at `scale` times its size whatever the user's text size, at once: `fontScale()` reads it and every text that allows font scaling is laid out again, as when the user changes the setting; lengths and `rem` stay as they are. It holds when the system's setting changes and over an embedding app's text size; `"system"` follows them again. A desktop app gives its users a text size of its own with it (on macOS `fontScale()` is otherwise 1). A scale that is not a finite number above 0 throws a `TypeError`. Rust: `set_font_scale(Some(1.3))` (`None` for the system's).

### fpsEnabled and setFpsEnabled

```ts
const fpsEnabled: Accessor<boolean>;
function setFpsEnabled(enabled: boolean): void;
```

`setFpsEnabled(true)` turns on the performance monitor, `false` turns it off: on macOS a panel at the top right of the app ([macOS](../docs/macos.md#performance-monitor)), on iOS, Android, Windows, Linux and GPUI one `nsh::fps` log line a second, on the terminal a status line ([Performance](../docs/performance.md#on-screen---fps)). `fpsEnabled()` is whether it measures, as the platform reports it (reactive), so a switch shows what the platform did; it is also on when the app was started with `--fps` or with the environment variable `NSH_FPS=1`. Where the platform has no monitor (the web) `fpsEnabled()` stays `false`. Rust: `set_fps_enabled(true)`, `fps_enabled() -> bool`.

```tsx
<Switch checked={fpsEnabled()} onChange={({ checked }) => setFpsEnabled(checked)} />
```

### setFpsMode

```ts
function setFpsMode(mode: "expanded" | "collapsed" | "hidden"): void;
```

How the performance monitor shows, now and whenever it shows later: `"expanded"`, its whole panel (the default); `"collapsed"`, a pill with the frame rate alone, colored by the frame budget; `"hidden"`, nothing on screen while it still measures and logs. A click on the panel switches between the first two. macOS's panel takes it ([macOS](../docs/macos.md#performance-monitor)); platforms without a panel ignore it, and Linux's panel collapses on a click but doesn't take it yet. `NSH_FPS=collapsed` or `NSH_FPS=hidden` start the monitor so. Rust: `set_fps_mode(FpsMode::Collapsed)`.

### perfStats

```ts
const perfStats: Accessor<PerfStats | null>;

interface PerfStats {
  readonly fps: number;
  readonly refreshRate: number | null;
  readonly dropped: number;
  readonly memory: number | null;
}
```

What the monitor measured over the last second, read once a second while it measures (`fpsEnabled()`), and `null` while it does not and until its first second, so an app can show it its own way. `fps` is the frames shown per second: an idle app reads low, which is not slowness (only display refreshes in which the app changed count). `refreshRate` is the rate the display refreshes at (Hz), `null` until the monitor saw it refresh; `dropped` is the share of recent frames that took longer than one refresh, from 0 to 1 (`0.05` is 5%; in Rust a `Percentage`, the same fraction). `memory` is the memory the process owns, in bytes, as the panel shows it: the physical footprint on Apple platforms (Activity Monitor's Memory column), the resident set elsewhere; `null` where the platform does not say, and in headless test runs. Headless test runs measure too and draw no frames: they read 0 fps. Rust: `perf_stats() -> Option<PerfStats>`.

```tsx
<If when={perfStats()}>
  <Text>{`${Math.round(perfStats()!.fps)} FPS`}</Text>
</If>
```

### inputModality

```ts
const inputModality: Accessor<"keyboard" | "pointer" | null>;
```

What the user last gave the app input with: `"keyboard"` after a key press (a modifier alone does not count, nor does a shortcut held with Command, Control or Alt, as browsers decide `:focus-visible`: Cmd+C after selecting with the mouse leaves `"pointer"`), `"pointer"` after a mouse button, a pen or a finger went down, and `null` before any input. It is the input [`focus-visible:`](../docs/tailwind.md) follows. Each input is reported before it acts, so an event handler reads the input that caused its event: a press reads `"pointer"`, the Return or Space that pressed a focused control reads `"keyboard"`. Reactive; it changes when the user switches between the two. Rust: `input_modality() -> Option<InputModality>`.

On phones and tablets a finger is `"pointer"` and a hardware keyboard's keys are `"keyboard"`. Whether an on-screen keyboard's keys count is the platform's (the web counts every `keydown`), so let the choices that depend on it come from presses and keys rather than typing there.

A menu that closes on a choice can give the focus back the way the user came: to the button that opened it when the keyboard chose (the WAI-ARIA menu button pattern), to the field the user works in when a pointer did.

```tsx
import { inputModality, type InputRef, type ViewRef } from "nsh";

let trigger: ViewRef | undefined;
let field: InputRef | undefined;

const choose = (item: string) => {
  apply(item);
  if (inputModality() === "keyboard") trigger?.focus();
  else field?.focus();
};
```

### shadersAvailable

```ts
const shadersAvailable: Accessor<boolean>;
```

Whether the platform draws shader views (`Shader`, `ShaderEffect`, `ShaderTransition`, `ScreenEffect`,
`ScreenTransition`), reactive. It is `true` on iOS, Android, macOS, Windows, Linux, GPUI, the web and in headless tests,
and `false` in a terminal and in apps built with the `shader` feature turned off. It starts `true` and turns `false`
for good when the first shader mounts on a machine whose GPU NSH cannot open (a browser without WebGL 2), so show the
shader while it holds and the app's own drawing otherwise ([Shader](../elements/shader.md#whether-shaders-draw)).
Rust: `shaders_available() -> bool`.

```tsx
<If when={shadersAvailable()} else={<Image src={backdrop} style={{ flex: 1 }} />}>
  <Shader source={BACKDROP} style={{ flex: 1 }} />
</If>
```

### platform

```ts
const platform: Platform;

interface Platform {
  readonly os: "ios" | "android" | "macos" | "windows" | "linux" | "web";
  readonly version: string;
  readonly idiom: "phone" | "pad" | "mac" | "tv" | "desktop" | "terminal";
  readonly desktop: boolean;
  readonly catalyst: boolean;
  select<T>(spec: PlatformSelectSpec<T>): T | undefined;
}
```

The platform the app runs on, constant while it runs.

| Member | Rust | Description |
|---|---|---|
| `os` | `os() -> Os` (`os().name()` is the TS string) | The operating system. iOS, the iOS simulator and Mac Catalyst report `"ios"`, browsers `"web"`. |
| `version` | `os_version() -> (u16, u16)` | iOS and desktops: the OS version (`"17.5"`); Android: the API level (`"35"`); the web: `"0.0"`. Rust gives the major and minor version, or the API level and 0 on Android. |
| `idiom` | `idiom() -> Idiom` | The kind of device: `"terminal"` in a terminal (`--target tui`): drawn on a grid of character cells, with desktop behavior (`desktop` is `true`; `os` is still the machine's); elsewhere `"desktop"` exactly where `desktop` is `true`, else `"phone"`, `"pad"` (an iPad, an Android tablet, Mac Catalyst in the iPad idiom), `"mac"` (Mac Catalyst in UIKit's Mac idiom, a mobile idiom) or `"tv"` (Apple TV, Android TV). |
| `desktop` | `is_desktop() -> bool` | Desktop behavior applies: macOS, Windows, Linux, browsers with a mouse and a wide window, and terminals. `desktop={{…}}` props, `select({ desktop })` and `idiom` `"desktop"` (outside a terminal) all follow it. Mac Catalyst runs the iOS backend, so it is mobile: `ios={{…}}` props apply there. [`nsh/desktop`](./nsh-desktop.md#isavailable)'s `isAvailable` is the narrower check for its window and menu APIs, which macOS, Windows and Linux have. |
| `catalyst` | `is_catalyst() -> bool` | The app runs under Mac Catalyst, in the Mac or the iPad idiom (`os` is `"ios"`). |
| `select(spec)` | `match os() { … }` | The value for this platform (see below). |

```tsx tabs
const columns = platform.desktop ? 3 : 1;
```

```rust tabs
let columns = if is_desktop() { 3 } else { 1 };
```

#### platform.select

```ts
interface PlatformSelectSpec<T> {
  ios?: T;
  android?: T;
  macos?: T;
  windows?: T;
  linux?: T;
  web?: T;
  mobile?: T;   // platform.desktop false: iOS (Mac Catalyst included), Android, phone and tablet browsers
  desktop?: T;  // platform.desktop true: macOS, Windows, Linux, desktop browsers, terminals
  native?: T;   // every platform but the web
  default?: T;
  [platform: string]: T | undefined; // a platform built outside NSH, by its platform.name
}
```

Returns the value for `platform.name` (on a platform built outside NSH), else the current OS (`ios`, `android`, `web`, ...), else `desktop` or `mobile` (by `platform.desktop`), else `native` (every platform but the web), else `default`, else `undefined`. Rust code matches on `os()` (with `platform_name()` and `is_desktop()`).

```tsx tabs
const shadow = platform.select({
  ios: { boxShadow: "0px 2px 8px rgb(0 0 0 / 0.15)" },
  android: { elevation: 4 },
});
```

```rust tabs
use nsh_core::platform::Os;

let card = view().p_4();
let card = match os() {
    Os::Ios => card.shadow([BoxShadow {
        offset_y: px(2.0),
        blur: px(8.0),
        color: rgba(0x00000026).into(),
        ..BoxShadow::default()
    }]),
    Os::Android => card.elevation(px(4.0)),
    _ => card,
};
```

> [!TIP]
> For props that only one platform has, prefer the `ios={{…}}` / `android={{…}}` props of TSX elements and components to branching on `platform` (see [Platform-specific code](../docs/platform-specific.md)).

### pixelRatio

```ts
const pixelRatio: Accessor<number>;
```

Device pixels per point (e.g. `3` on most iPhones). Reactive: it changes when the surface moves to a screen of another density (on Mac Catalyst or an external display) and when Android's display size setting changes the density. On the desktops it is the host display's scale; a window's own scale is `currentWindow().state()?.scaleFactor`. Rust: `pixel_ratio() -> f32`, and `round_to_nearest_pixel(points)` for a length on whole device pixels; in TSX that length is `Math.round(x * pixelRatio()) / pixelRatio()`.

```tsx tabs
const hairline = () => 1 / pixelRatio();
```

```rust tabs
let hairline = move || px(1.0 / pixel_ratio());
```

### openUrl

```ts
function openUrl(url: string): Promise<OpenUrlResult>;

interface OpenUrlResult {
  opened: boolean;
}
```

Opens `url` outside the app: a web page in the browser, a `mailto:` link in the mail app, a `tel:` link in the phone app, and any scheme another app registered (`maps:`, a host app's own `lb://` links). It resolves with `{ opened }`, whether something opened it: `false` when no app handles the scheme. Rust: `open_url(url)` of `nsh_core::prelude`, an answer to await in a task (or to drop), the same `bool`.

```tsx tabs
<Button
  onPress={async () => {
    const { opened } = await openUrl("mailto:help@example.com");
    if (!opened) {
      console.warn("no mail app");
    }
  }}
>
  <Text>Contact us</Text>
</Button>
```

```rust tabs
button()
    .child(text("Contact us"))
    .on_press(|| {
        spawn(async {
            if !open_url("mailto:help@example.com").await {
                log::warn!("no mail app");
            }
        });
    })
```

- The URL is absolute (it has a scheme). URLs that would run code or reach the app's own data, `javascript:`, `data:`, `blob:`, `file:`, `about:` and `asset:`, reject the promise with a `TypeError`, as do relative addresses and file paths (`C:/…` on Windows). `openUrl` never throws: every failure rejects.
- An app that declares capabilities needs `openUrl`: `"openUrl": true` for every scheme, or `"openUrl": { "schemes": ["https", "mailto"] }` for those listed; other URLs reject with an `Error` whose `code` is `"ERR_ACCESS_DENIED"`, `permission` `"openUrl"` and `resource` the URL (see [Sandbox and capabilities](../docs/sandbox-and-capabilities.md)). In Rust, `open_url` answers `false` for them and logs why.
- The embedding app sees the URL first and can route it through its own router instead (Swift `NshAppView.onOpenURL`, Java `NshView.setOpenUrlHandler`, Rust `AppView::host().handle_open_url`; see [iOS](../docs/ios.md#links-the-app-opens) and [Android](../docs/android.md#links-the-app-opens)). `opened` is then `true`.
- Each platform opens it with its own opener: `UIApplication.open` on iOS (the host app's application when embedded), an `ACTION_VIEW` intent on Android, `NSWorkspace` on macOS, `ShellExecuteW` on Windows, `GtkUriLauncher` on Linux, GPUI's `open_url`, a new tab on the web. `nsh test` records the URLs instead of opening them.
- A [`TextView`](../elements/text-view.md) opens its links this way with `links="open"`.

### Layout direction

The layout direction follows the user's language: in a right-to-left language (Arabic, Hebrew, ...) the app lays out right to left, rows run from the right, and `left` / `right` style properties (`marginLeft`, `paddingRight`, ...) mean start and end. Changes apply at once, with no restart.

A view's `direction` style (`"ltr"`, `"rtl"` or `"inherit"`, the default) sets the direction of its own subtree; in Rust, `.direction(LayoutDirection::..)`.

```tsx tabs
<View style={{ direction: "rtl", flexDirection: "row", gap: 8 }}>
  <Text>First</Text>
  <Text>Second</Text>
</View>
```

```rust tabs
view().direction(LayoutDirection::Rtl).flex_row().gap_2().child(text("First")).child(text("Second"))
```

### Related

- Safe area insets (Rust `safe_area()`; TSX `safeArea()`, `safeAreaInsets()`) and the software keyboard (Rust `keyboard_height()`; TSX `keyboardFrame()`) are in [Safe area and keyboard](#safe-area-and-keyboard).
- Screen reader and reduced motion settings are in [Accessibility](#accessibility).

## registerFont

```ts
function registerFont(source: string | Uint8Array): Promise<RegisteredFont>;

interface RegisteredFont {
  family: string;
}
```

Registers a font while the app runs and resolves with `{ family }`, its family name, for `fontFamily`: a font the app downloaded or made, as TrueType, OpenType, WOFF or WOFF2 data, or the URL of one (a file of the app's, `asset:/...`, or one on the network, read as `fetch` reads it: the `network` capability applies). Text that names the family is laid out with it from then on, and text shown before again. When the `network` capability does not grant the URL, or a URL it redirects to, it rejects with an `Error` whose `code` is `"ERR_ACCESS_DENIED"`, `permission` `"network"` and `resource` the URL refused, as `fetch` does; it rejects with an `Error` when the URL does not load or the data is no font. Rust: `register_font(data) -> Answer<Result<String, String>>`, awaited in a task. Fonts the app ships are registered before the first frame instead ([Fonts](../docs/fonts.md#registering-a-font-while-the-app-runs)).

## PanResponder

Pan responders are drag gestures on top of the gesture responder system: the element claims the touches of a gesture, then hears them alone with the gesture state, which tracks the touches' centroid, the distance moved and the velocity for you. Rust code claims them with `.claim_touches(TouchClaim::…)` and hears them with `.on_responder_*` listeners whose `ResponderEvent` carries a `PanGesture`, all in `nsh_core::prelude`; TSX imports `PanResponder` from `nsh`, whose `onPanResponder…` callbacks receive the touch event and the gesture state.

```tsx tabs
import { PanResponder, type PanResponderGestureState } from "nsh";
```

```rust tabs
use nsh_core::prelude::*; // TouchClaim, ClaimRequest, ResponderEvent, PanGesture
```

> [!TIP]
> A pan responder delivers every move to the app's code, so it suits gestures that change app state (reordering, swipe-to-delete decisions). To move a view with the finger, the native gesture values are faster: `.pan_values(x, y)`, `.pinch_value(scale)` and `.rotation_value(angle)` in Rust, the `pan={{ x, y }}`, `pinch` and `rotation` props in TSX. The drag writes [animated values](#animation) on the UI thread and the app only hears when it starts and ends (`on_pan_start` / `on_pan_end`, `onPanStart` / `onPanEnd`). See [Touch and gestures](../docs/touch-and-gestures.md).

### PanResponder.create

```ts
const PanResponder: { create(config: PanResponderCallbacks): PanResponderInstance };

interface PanResponderInstance {
  panHandlers: TouchProps;
}
```

Creates a pan responder. Spread its `panHandlers` on the view that should receive the gesture. In Rust, the view claims the touches and listens itself:

```tsx tabs
import { mount, signal, View } from "nsh";
import { PanResponder } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  const pos = signal({ x: 0, y: 0 });
  let start = { x: 0, y: 0 };
  const pan = PanResponder.create({
    onStartShouldSetPanResponder: () => true,
    onPanResponderGrant: () => (start = pos()),
    onPanResponderMove: (_, g) => pos.set({ x: start.x + g.dx, y: start.y + g.dy }),
    onPanResponderRelease: (_, g) => console.log(`released at ${g.vx.toFixed(0)} pt/s`),
  });
  return (
    <View style={{ flex: 1 }}>
      <View
        {...pan.panHandlers}
        style={{
          width: 64,
          height: 64,
          borderRadius: 32,
          backgroundColor: "#6366f1",
          transform: [{ translateX: pos().x }, { translateY: pos().y }],
        }}
      />
    </View>
  );
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
```

```rust tabs
use nsh_core::prelude::*;

#[component]
pub fn App() -> impl IntoElement {
    let pos = signal((0.0_f32, 0.0_f32));
    let start = stored((0.0_f32, 0.0_f32));
    view().flex_1().child(
        view()
            .size(px(64.0))
            .rounded(px(32.0))
            .bg(rgb(0x6366f1))
            .style_with(move |s| {
                let (x, y) = pos.get();
                s.translate_x(px(x)).translate_y(px(y))
            })
            .claim_touches(TouchClaim::on_start())
            .on_responder_grant(move |_: &ResponderEvent| {
                start.replace(pos.get_untracked());
            })
            .on_responder_move(move |e: &ResponderEvent| {
                let (x, y) = start.get();
                pos.set((x + e.gesture.delta.x.0, y + e.gesture.delta.y.0));
            })
            .on_responder_release(move |e: &ResponderEvent| {
                log::info!("released at {:.0} pt/s", e.gesture.vx);
            }),
    )
}
```

### Callbacks

Every callback receives the touch event (`GestureResponderEvent`, from [`nsh`](#types)) and the gesture state. In Rust, a claim decides with `.ask(|request: &ClaimRequest| …)`, calling `request.claim()` to take the touches (without `ask` it takes them always), and each listener gets a `ResponderEvent` whose `gesture` is the state.

```ts
type PanHandler<R = void> = (e: GestureResponderEvent, gestureState: PanResponderGestureState) => R;
```

| Callback | Rust | Returns | Called when |
|---|---|---|---|
| `onStartShouldSetPanResponder` | `.claim_touches(TouchClaim::on_start())` | `boolean` | A finger goes down: return `true` to become the responder. Asked from the touched view outwards. |
| `onStartShouldSetPanResponderCapture` | `TouchClaim::on_start().capture()` | `boolean` | The same, asked from the outside in before the bubbling one (a parent taking the gesture from its children). |
| `onMoveShouldSetPanResponder` | `TouchClaim::on_move().ask(…)` | `boolean` | A finger moves: return `true` to become the responder (e.g. only once `Math.abs(g.dx) > 10`). |
| `onMoveShouldSetPanResponderCapture` | `TouchClaim::on_move().capture()` | `boolean` | The same, capture phase. |
| `onPanResponderGrant` | `.on_responder_grant(…)` | | This view is the responder now: the gesture starts. |
| `onPanResponderReject` | `.on_responder_reject(…)` | | Another view is the responder and would not let go. |
| `onPanResponderStart` | `.on_responder_start(…)` | | A finger went down while responding. |
| `onPanResponderMove` | `.on_responder_move(…)` | | The fingers moved. |
| `onPanResponderEnd` | `.on_responder_end(…)` | | A finger lifted while responding. |
| `onPanResponderRelease` | `.on_responder_release(…)` | | The last finger lifted: the gesture ended. |
| `onPanResponderTerminate` | `.on_responder_terminate(…)` | | Another view (or a native gesture, like a scroll view) took the touches. |
| `onPanResponderTerminationRequest` | `.keep_touches(true)` keeps them | `boolean` | Another view wants the touches: return `false` to keep them (default `true`). |
| `onShouldBlockNativeResponder` | `TouchClaim::block_native(…)` | `boolean` | Whether to keep native scroll views and the pans around it from taking the touches while responding (default `true`). |

### PanResponderGestureState

```ts
interface PanResponderGestureState {
  stateID: number;
  moveX: number;               // latest centroid of the touches (surface points)
  moveY: number;
  x0: number;                  // the centroid when the responder was granted
  y0: number;
  dx: number;                  // distance moved since the grant
  dy: number;
  vx: number;                  // velocity, points per second
  vy: number;
  numberActiveTouches: number;
}
```

Rust: `PanGesture`, with points as `Point<Points>`.

| Field | Rust | Description |
|---|---|---|
| `stateID` |  | Identifies the gesture. |
| `moveX`, `moveY` | `position` | Latest position of the touches' centroid, in surface points. |
| `x0`, `y0` | `origin` | Where the centroid was when the responder was granted. |
| `dx`, `dy` | `delta` | Distance moved since the grant. |
| `vx`, `vy` | `vx`, `vy` | Velocity in points per second. |
| `numberActiveTouches` | `active_touches` | Fingers down. |

### Inside scroll views

While a pan responder is the responder, native scroll views around it do not scroll and the pans around it (a sheet's swipe to close) do not start (`onShouldBlockNativeResponder` defaults to `true`). To let a horizontal swipe coexist with vertical scrolling, become the responder only on horizontal moves:

```tsx tabs
const swipe = PanResponder.create({
  onMoveShouldSetPanResponder: (_, g) => Math.abs(g.dx) > 10 && Math.abs(g.dx) > Math.abs(g.dy),
  onPanResponderMove: (_, g) => offset.set(g.dx),
  onPanResponderRelease: (_, g) => (Math.abs(g.dx) > 120 ? remove() : offset.set(0)),
  onPanResponderTerminate: () => offset.set(0),
});
```

```rust tabs
view()
    .claim_touches(TouchClaim::on_move().ask(|request: &ClaimRequest| {
        let d = request.event.gesture.delta;
        if d.x.0.abs() > 10.0 && d.x.0.abs() > d.y.0.abs() {
            request.claim();
        }
    }))
    .on_responder_move(move |e: &ResponderEvent| offset.set(e.gesture.delta.x.0))
    .on_responder_release(move |e: &ResponderEvent| {
        if e.gesture.delta.x.0.abs() > 120.0 { remove() } else { offset.set(0.0) }
    })
    .on_responder_terminate(move |_: &ResponderEvent| offset.set(0.0))
```

For a pan the platform recognizes, `TouchClaim::on_pan(PanActivation::horizontal(10.0, 10.0))` decides on the main thread as the fingers move. The underlying responder props (`onStartShouldSetResponder`, `onResponderGrant`, `onTouchStart`, ...) can also be used directly on any element; see [Elements](../elements/index.md).

## Clipboard

The clipboard API reads and writes the system clipboard: text everywhere (`UIPasteboard` on iOS, `ClipboardManager` on Android, `NSPasteboard`, GDK and the Win32 clipboard on desktops, `navigator.clipboard` on the web), images on iOS, Android, the desktops and the web, and the files copied in a file manager on the desktops and Mac Catalyst (on Android, the files an app put on the clipboard). Rust code calls the functions of `nsh_core::prelude` (`set_clipboard_text`, `clipboard_text`, ...); TSX imports `Clipboard` from `nsh`.

```tsx tabs
import { Clipboard } from "nsh";
```

```rust tabs
use nsh_core::prelude::*; // set_clipboard_text, clipboard_text, clipboard_image, ...
use nsh_core::element::ClipboardImage;
```

```ts
const Clipboard: {
  writeText(text: string): Promise<ClipboardWrite>;
  write(item: ClipboardItem): Promise<ClipboardWrite>;
  readText(): Promise<string>;
  hasText(): Promise<boolean>;
  writeImage(src: string): Promise<void>;
  readImage(): Promise<ClipboardImage | null>;
  hasImage(): Promise<boolean>;
  readFiles(): Promise<string[]>;
};

type ClipboardWrite = "written" | "failed" | "requested";

interface ClipboardItem {
  text: string; // the content as plain text
  html?: string; // the same content as HTML
}

interface ClipboardImage {
  url: string; // a URL that Image shows and fetch reads
  size: PixelSize; // in pixels
}
```

| TS | Rust (`nsh_core::prelude`) |
|---|---|
| `await Clipboard.writeText(text)` | `set_clipboard_text(text).await -> ClipboardWrite` |
| `await Clipboard.write({ text, html })` | `set_clipboard_item(item).await -> ClipboardWrite` (a `ClipboardItem`) |
| `await Clipboard.readText()` | `clipboard_text().await -> String` |
| `await Clipboard.hasText()` | `clipboard_has_text().await -> bool` |
| `await Clipboard.writeImage(src)` | `set_clipboard_image(src)` |
| `await Clipboard.readImage()` | `clipboard_image().await -> Option<ClipboardImage>` |
| `await Clipboard.hasImage()` | `clipboard_has_image().await -> bool` |
| `await Clipboard.readFiles()` | `clipboard_files().await -> Vec<String>` |

The Rust reads return answers to await in a task (`spawn`, or an `async` module function); `ClipboardImage` is `nsh_core::element::ClipboardImage`, with `url` and `size` (a `Size<DevicePixels>`).

Images go through the clipboard on iOS, Android, the desktops and the web. Android's clipboard holds an image as a
`content:` URI: `writeImage` keeps the image in the app's cache and puts the app's URI of it on the clipboard, and
`readImage` reads the first image the clip's URIs hold, as long as the app that put it there still serves it.

The user can also copy from a [selectable text](../elements/text.md) themselves; the clipboard API is for copying from code, such as a Copy button.

### Clipboard.writeText

```ts
writeText(text: string): Promise<ClipboardWrite>;
```

Puts `text` on the clipboard, replacing what was there. Rust: `set_clipboard_text(text)`.

It resolves to what became of the write: `"written"` when the system clipboard took it (Windows, macOS, the web),
`"failed"` when it refused it (another app holds the clipboard, the browser declined), and `"requested"` where the
platform does not say (iOS, Android, Linux, a GPUI host, a terminal). NSH never reads the clipboard back to find out.
Show "Copied" only for `"written"`, and keep a way to copy by hand for `"failed"`. In Rust the answer is a
`ClipboardWrite`; drop it when the result does not matter, the write happens either way.

Android's clipboard takes a text of up to about 1 MB; a larger one leaves it as it was.

```tsx tabs
import { signal, Text, View } from "nsh";
import { Clipboard } from "nsh";

const copied = signal(false);

<View
  onPress={async () => {
    await Clipboard.writeText(code());
    copied.set(true);
  }}
>
  <Text>{copied() ? "Copied" : "Copy"}</Text>
</View>;
```

```rust tabs
use nsh_core::prelude::*;

fn copy_button(code: Signal<String>) -> impl IntoElement {
    let copied = signal(false);
    view()
        .role(AccessibilityRole::Button)
        .on_press(move || {
            set_clipboard_text(code.get());
            copied.set(true);
        })
        .child(text(move || if copied.get() { "Copied" } else { "Copy" }))
}
```

### Clipboard.write

```ts
write(item: ClipboardItem): Promise<ClipboardWrite>;
```

Puts the same content as plain text and as HTML on the clipboard, replacing what was there, as a browser copies a
selection: apps that read formatting (mail, documents, rich text editors) paste the HTML, others the text. `html` is
a fragment (`<p>Hello <b>world</b></p>`), not a whole page. Without `html` it is `writeText(text)`. Rust:
`set_clipboard_item(item)` with a `ClipboardItem`.

A `ClipboardItem` is one item on the clipboard in several formats, as GPUI's `ClipboardItem` is; here it is a plain
object of its formats, `{ text, html? }`, a type only (the browser's `ClipboardItem` class stays the page's). Every
format of an item goes on in one write, and formats the clipboard learns later join the same item.

The HTML goes on as each platform's HTML type, in one write with the text: `text/html` on the web and Linux,
`public.html` on macOS and iOS, an HTML clip on Android and `HTML Format` on Windows. GPUI and terminals put the text.
On the web, a write made while the user's key or press is handled (a `RichEditor`'s copy) goes through the page's copy
event, as a browser copies a selection. `Clipboard.readText` reads the text back; a paste reads the HTML (`onPaste`'s
`html`).

```tsx tabs
import { Clipboard } from "nsh";

await Clipboard.write({ text: "Hello world", html: "<p>Hello <b>world</b></p>" });
```

```rust tabs
use nsh_core::prelude::*;

let mut item = ClipboardItem::default();
item.text = "Hello world".into();
item.html = Some("<p>Hello <b>world</b></p>".into());
set_clipboard_item(item);
```

### Clipboard.readText

```ts
readText(): Promise<string>;
```

Resolves with the clipboard's text, or `""` when it holds none. Rust: `clipboard_text()`. On iOS, reading the clipboard can show the system's paste notice ("App pasted from …"), and on Android 10 and later only the app in the foreground can read it. Read it when the user asks to paste, not on every screen.

```tsx tabs
const pasted = await Clipboard.readText();
if (pasted) code.set(pasted.trim());
```

```rust tabs
spawn(async move {
    let pasted = clipboard_text().await;
    if !pasted.is_empty() {
        code.set(pasted.trim().to_string());
    }
});
```

### Clipboard.hasText

```ts
hasText(): Promise<boolean>;
```

Resolves with whether the clipboard holds text, without reading it: no paste notice on iOS. Rust: `clipboard_has_text()`. Use it to decide whether to show a Paste button. On the web, browsers only tell by reading, so it may ask the user for permission.

```tsx tabs
const canPaste = signal(false);
Clipboard.hasText().then((has) => canPaste.set(has));
```

```rust tabs
let can_paste = signal(false);
spawn(async move { can_paste.set(clipboard_has_text().await) });
```

### Clipboard.readImage

```ts
readImage(): Promise<ClipboardImage | null>;
```

Resolves with the clipboard's image, or `null` when it holds none: a pasted screenshot, or an image copied in a browser
or an image editor. Rust: `clipboard_image()`, `None` when it holds none. `url` is a URL of the image (PNG, or the
clipboard's own JPEG, GIF, WebP or BMP) that an [`Image`](../elements/image.md) shows as its `src` and `fetch` reads:
`fetch(url)` gives its bytes, for an upload. `size` (`width` and `height`) is its size in pixels, as decoded. As with
`readText`, read it when the user asks to paste. Images of up to 48 MB (encoded) are read, so the image fits in the
app's memory; a larger one rejects with an `Error` whose `code` is `"ERR_NSH_QUOTA_EXCEEDED"` (its message gives the
image's size and the limit), while `hasImage` resolves `true`. Rust: `clipboard_image()` answers `None` for it.

```tsx tabs
import { Image, signal, View } from "nsh";
import { Clipboard, type ClipboardImage } from "nsh";

const attachments = signal<ClipboardImage[]>([]);

async function paste() {
  const image = await Clipboard.readImage();
  if (image) attachments.set([...attachments(), image]);
}

async function upload(image: ClipboardImage) {
  const body = new FormData();
  body.append("file", await (await fetch(image.url)).blob(), "screenshot.png");
  await fetch("https://example.com/upload", { method: "POST", body });
}

<View class="flex-row gap-2">
  <Each of={attachments()}>
    {(image) => <Image src={image().url} style={{ width: 64, height: 64, borderRadius: 8 }} />}
  </Each>
</View>;
```

```rust tabs
use base64::Engine as _;
use nsh_core::{element::ClipboardImage, prelude::*};

fn attachments() -> impl IntoElement {
    let attachments = signal(Vec::<ClipboardImage>::new());
    let paste = move || {
        spawn(async move {
            if let Some(image) = clipboard_image().await {
                attachments.update(|list| list.push(image));
            }
        });
    };
    view()
        .flex_row()
        .gap_2()
        .child(text("Paste").on_press(paste))
        .child(each(
            attachments,
            |shot: &ClipboardImage| shot.url.clone(),
            |shot, _| image(move || shot.with(|s| s.url.clone())).size(px(64.0)).rounded(px(8.0)),
        ))
}

async fn upload(image: &ClipboardImage) -> Result<HttpResponse, String> {
    let (_, data) = image.url.split_once(',').ok_or("not a data: URL")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| e.to_string())?;
    let request = HttpRequest::post("https://example.com/upload", bytes).header("Content-Type", "image/png");
    fetch(request).await
}
```

A chat-style app where users paste screenshots into a composer binds the paste shortcut while its input has the focus
and takes the image when there is one:

```tsx tabs
import { keymap } from "nsh";

keymap.bind("mod+v", async () => {
  if (await Clipboard.hasImage()) return paste();
  insertText(await Clipboard.readText());
}, { when: "always" });
```

```rust tabs
use nsh_core::keymap::When;

on_key_with("mod+v", KeyOptions { when: When::Always, ..KeyOptions::default() }, move |_| {
    spawn(async move {
        if clipboard_has_image().await {
            paste().await;
        } else {
            insert_text(&clipboard_text().await);
        }
    });
});
```

### Clipboard.hasImage

```ts
hasImage(): Promise<boolean>;
```

Resolves with whether the clipboard holds an image, without reading it: no paste notice on iOS. Rust:
`clipboard_has_image()`.

### Clipboard.writeImage

```ts
writeImage(src: string): Promise<void>;
```

Puts the image of `src`, a base64 `data:` URL or the `url` `readImage` gave, on the clipboard, replacing what it holds.
Rust: `set_clipboard_image(src)`. On Windows the image goes on the clipboard as PNG and a bitmap (`CF_DIB`), which
browsers, Office, the Snipping Tool and legacy Win32 apps read; non-PNG images are converted to PNG. On
the web the image goes on the clipboard as a PNG, the image format browsers write; an image of another format also goes
on as it is, as HTML (`<img>`, in a paste's `html`) and, in Chromium browsers, as the original `readImage` returns, so a
GIF keeps its frames. On Android the image goes on the clipboard as a `content:` URI the app serves from its cache, and
the next `writeImage` replaces it there: an image written earlier no longer pastes.

```tsx tabs
await Clipboard.writeImage(image.url);
```

```rust tabs
set_clipboard_image(image.url.clone());
```

### Clipboard.readFiles

```ts
readFiles(): Promise<string[]>;
```

Resolves with the `file:` URLs of the files and folders copied in a file manager (Finder, Explorer, Files), in their
order, or `[]`: the same URLs a [file drop](../elements/view.md#desktop-file-drops) gives. Rust: `clipboard_files()`.
Parse a URL to get its path. On Android they are the files an app put on the clipboard as `content:` URIs (the image
`writeImage` put there among them), copied into the app's cache.

```tsx tabs
const files = await Clipboard.readFiles();
const names = files.map((url) => decodeURIComponent(new URL(url).pathname.split("/").pop()!));
```

```rust tabs
let paths: Vec<std::path::PathBuf> = clipboard_files()
    .await
    .iter()
    .filter_map(|file| url::Url::parse(file).ok()?.to_file_path().ok())
    .collect();
```

> [!NOTE]
> When your app declares `capabilities` in `nsh.json`, the clipboard must be granted with `"clipboard": true`. Without it every function of `Clipboard` rejects with an `Error` whose `code` is `"ERR_ACCESS_DENIED"`, `permission` `"clipboard"` and `resource` `""`, and nothing reaches the system clipboard. In Rust, the writes leave the clipboard as it is and the reads answer what an empty clipboard does (`""`, `None`, an empty list, `false`), and the refusal is logged. See [Sandbox and capabilities](../docs/sandbox-and-capabilities.md).
>
> ```tsx
> try {
>   await Clipboard.writeText(code());
> } catch (error) {
>   if (error.code === "ERR_ACCESS_DENIED") showHint("Copying is turned off for this app");
>   else throw error;
> }
> ```

## Picker

The picker API shows the system's picker for photos and gives the app the images the user picks: the Photos picker on
iOS (`PHPickerViewController`), the Photo Picker on Android, an open panel or file dialog on the desktops and a file
input in a browser. On iOS and Android the picker runs outside the app and hands over only what the user picks, so it
needs no photo library permission. Each picked image arrives as a `File` (TSX) or a `PickedFile` (Rust) whose bytes stay
native: show it with `URL.createObjectURL(file)` in an [`Image`](../elements/image.md), upload it with `fetch` and
`FormData`. Rust code calls `pick_images` of `nsh_core::prelude`; TSX imports `Picker` from `nsh`.

```tsx tabs
import { Picker, type PickedImage } from "nsh";
```

```rust tabs
use nsh_core::picker::{PickRequest, PickedFile};
use nsh_core::prelude::*; // pick_images
```

```ts
const Picker: {
  pickImages(options?: PickImagesOptions): Promise<PickedImage[]>;
  pickFiles(options?: PickFilesOptions): Promise<PickedFile[]>;
};

interface PickFilesOptions {
  multiple?: boolean; // let the user pick several (false: one)
  limit?: number; // at most this many when multiple (up to 100)
  filters?: { name: string; extensions: string[] }[]; // the types offered (none: any file)
  maxSize?: number; // the largest file read, in bytes (512 MiB, also the most)
}

interface PickedFile {
  file: File | null; // name, type, size in bytes and the bytes, as they are; null when not read
  name: string;
  type: string;
  size: number; // in bytes, read or not
  status: "read" | "tooLarge"; // "tooLarge": larger than maxSize, its bytes not read
}

interface PickImagesOptions {
  multiple?: boolean; // let the user pick several (false: one)
  limit?: number; // at most this many when multiple (up to 100)
  maxDimension?: number; // scale images whose longer side is longer, in pixels
  quality?: number; // JPEG quality from 0 to 1 (0.9)
  format?: "compatible" | "current"; // "compatible": HEIC and the like as JPEG
}

interface PickedImage {
  file: File; // name, type, size in bytes and the bytes
  size: PixelSize; // upright
}
```

| TS | Rust |
|---|---|
| `await Picker.pickImages(options)` | `pick_images(request).await -> Vec<PickedFile>` |
| `multiple`, `limit` | `PickRequest::new(multiple, limit)` (`limit`: 0 for up to 100) |
| `maxDimension` | `request.max_dimension = Some(DevicePixels(2048))` |
| `quality` | `request.quality = Some(Percentage(0.8))` |
| `format` | `request.format = PickFormat::Current` |
| `image.file.name`, `.type`, `.size` | `file.name`, `file.mime`, `file.data.len()` |
| `image.size` | `file.size` (`Size<DevicePixels>`) |
| `await Picker.pickFiles(options)` | `pick_files(request).await -> Vec<PickedFile>` |
| `filters` | `FilePickRequest::new(multiple, limit).filter(FileFilter::new("Documents", ["pdf"]))` |
| `maxSize` | `.max_size(10 << 20)` |
| `picked.status`, `.size` | `file.status` (`PickedStatus::TooLarge`), `file.len` |

For desktop native open/save file and folder dialogs that return local paths (to use with `fs/promises`), see [`FileDialog`](./nsh-desktop.md#filedialog) in `nsh/desktop`.

### Picker.pickImages

```ts
pickImages(options?: PickImagesOptions): Promise<PickedImage[]>;
```

Shows the picker and resolves with the images the user picked, in the order picked, or `[]` when the user cancels.
Rust: `pick_images(request)`, an answer to await in a task (`spawn`, or an `async` module function). `pickImages`
never throws: options out of range (`limit: 0`, a `quality` outside 0 to 1) reject the promise with a `RangeError`, and a
pick the app's capabilities do not grant rejects with `ERR_ACCESS_DENIED` (below). A cancel is the user's answer, not a
failure: it resolves `[]`.

The images come ready to send:

- **Formats every browser and server take.** JPEG, PNG, GIF and WebP come as they are; a photo stored in another
  format (HEIC on iPhones, HEIF, TIFF) comes as a JPEG. `format: "current"` keeps the stored format.
- **Scaled down natively.** With `maxDimension`, an image whose longer side is longer is scaled to fit it, upright, and
  encoded again: a PNG as a PNG, anything else as a JPEG of `quality`. Phone photos are 12 to 48 megapixels; scaling
  them to 2048 pixels before an upload makes them a few hundred kilobytes. A `quality` encodes JPEGs again too.
- **What it shows.** `size` is the image's size in pixels as it shows, its camera orientation applied. An image NSH
  encodes again carries no metadata (no location); one that comes as it is keeps its own.

On Linux and in GPUI windows, the dialog offers the formats the request takes (with `"compatible"`: JPEG, PNG,
GIF and WebP) and the files come as they are stored, at their own size.

A chat composer attaches a photo, shows it while the message is written, and uploads it when it is sent:

```tsx tabs
import { Image, signal, Text, View } from "nsh";
import { Picker } from "nsh";

const attached = signal<{ file: File; src: string } | null>(null);

async function choosePhoto() {
  const [picked] = await Picker.pickImages({ maxDimension: 2048, quality: 0.85 });
  if (picked) attached.set({ file: picked.file, src: URL.createObjectURL(picked.file) });
}

async function send(text: string) {
  const body = new FormData();
  body.append("text", text);
  if (attached()) body.append("photo", attached()!.file);
  await fetch("https://example.com/messages", { method: "POST", body });
  if (attached()) URL.revokeObjectURL(attached()!.src);
  attached.set(null);
}

<View class="flex-row items-center gap-2">
  <View role="button" accessibilityLabel="Choose a photo" onPress={choosePhoto}>
    <Text>Photo</Text>
  </View>
  <If when={attached()}>
    <Image src={attached()!.src} style={{ width: 48, height: 48, borderRadius: 8 }} />
  </If>
</View>;
```

```rust tabs
use nsh_core::geometry::{DevicePixels, Percentage};
use nsh_core::picker::{PickRequest, PickedFile};
use nsh_core::prelude::*;

fn attach_button(attached: Signal<Option<PickedFile>>) -> impl IntoElement {
    view()
        .role(AccessibilityRole::Button)
        .accessibility_label("Choose a photo")
        .on_press(move || {
            let mut request = PickRequest::new(false, 1);
            request.max_dimension = Some(DevicePixels(2048));
            request.quality = Some(Percentage(0.85));
            let picked = pick_images(request);
            spawn(async move {
                if let Some(file) = picked.await.into_iter().next() {
                    attached.set(Some(file));
                }
            });
        })
        .child(text("Photo"))
}

async fn upload(file: &PickedFile) -> Result<HttpResponse, String> {
    let request = HttpRequest::post("https://example.com/upload", file.data.to_vec())
        .header("Content-Type", file.mime.as_str());
    fetch(request).await
}
```

Several photos at once:

```tsx tabs
const images = await Picker.pickImages({ multiple: true, limit: 9, maxDimension: 2048 });
photos.set([...photos(), ...images.map((image) => URL.createObjectURL(image.file))]);
```

```rust tabs
let picked = pick_images(PickRequest::new(true, 9));
spawn(async move {
    let files = picked.await;
    photos.update(|list| list.extend(files));
});
```

### Picker.pickFiles

```ts
pickFiles(options?: PickFilesOptions): Promise<PickedFile[]>;
```

Shows the system's picker for files of any type and resolves with what the user picked, or `[]` when the user cancels.
It rejects as `pickImages` does: a `RangeError` for options out of range (`limit: 0`, a filter without extensions) and
`ERR_ACCESS_DENIED` without the `picker` capability. Rust: `pick_files(request)`.

```tsx
const picked = await Picker.pickFiles({
  multiple: true,
  filters: [{ name: "Documents", extensions: ["pdf", "md"] }],
  maxSize: 10 * 1024 * 1024,
});
for (const { file, name } of picked) {
  if (!file) {
    showError(`${name} is larger than 10 MB`);
    continue;
  }
  const form = new FormData();
  form.append("document", file);
  await fetch("https://api.example.com/documents", { method: "POST", body: form });
}
```

| Platform | Picker | Filters |
|---|---|---|
| macOS | `NSOpenPanel`: a sheet of the app's window, or, while that window is out of sight (a tray app's hidden main window), a panel of its own in front | All the extensions at once |
| Windows | `IFileOpenDialog` | One choice per filter, shown by its name |
| Linux | `GtkFileDialog` (the portal's where there is one) | One choice per filter, shown by its name |
| iOS | `UIDocumentPickerViewController`, as copies | All the extensions at once |
| Android | `ACTION_OPEN_DOCUMENT` | By media type; an extension Android knows no type of offers any file |
| Web | `<input type=file>` | All the extensions at once |
| GPUI | GPUI's open dialog, which offers any file | Files that do not pass are left out afterwards |

None needs a permission. Files come as they are: nothing is converted, and each keeps its name. A file's whole bytes are
read into memory, up to `maxSize` (512 MiB when not given, and never more): a larger file is not read and comes with its
name, type and size only (`file` null, `status` `"tooLarge"`), so the app can tell the user. A filter is what the
picker offers, not a promise: check what you get.

### Embedding apps

An app that embeds NSH and has a picker of its own (one with the app's own albums, say) answers the picks itself: in
Rust, a `PickerBackend` (`nsh_core::picker`) given to the engine (`EngineConfig::picker`, or `AppView::set_picker` in
GPUI and GPUI Kit apps) receives every pick's `PickRequest` and returns the files, and the system's picker is not
shown. The files it returns are completed as the platform's are: cut to the request's limit, their sizes, types and
extensions read from their bytes. `pick_files` answers `pickFiles` the same way; a backend that does not implement it cancels those picks, and the
system's picker is still not shown.

### Tests

`nsh test` answers picks headless and on every `--target` without opening a system picker: `app.onPick(handler)` returns the files the user picks (`{ name, type, data }`),
and without a handler a pick is cancelled. See [Testing](../docs/testing-and-trace.md).

> [!NOTE]
> When your app declares `capabilities` in `nsh.json`, the picker must be granted with `"picker": true`. Without it
> `pickImages` and `pickFiles` show nothing and reject with an `Error` whose `code` is `"ERR_ACCESS_DENIED"`, `permission`
> `"picker"` and `resource` `""`. In Rust, `pick_images` and `pick_files` answer no files and the refusal is logged. See
> [Sandbox and capabilities](../docs/sandbox-and-capabilities.md).

## Notifications

`Notifications` shows system notifications and sets the app's icon badge, the Dock's on macOS. Ask for the permission
when the user does something that needs it, then show:

```tsx
import { Notifications } from "nsh";

Notifications.on("press", ({ id }) => openChat(id));

async function notifyMe() {
  if ((await Notifications.requestPermission()) !== "granted") return;
  await Notifications.show({ id: "chat:42", title: "Ada", body: "Are you coming?" });
  Notifications.setBadge(1);
}
```

Rust code calls `request_notification_permission`, `show_notification`, `close_notification`,
`close_all_notifications`, `set_badge` and `next_notification_press` of `nsh_core::prelude`.

| Platform | Notifications | Badge |
| --- | --- | --- |
| macOS | The notification center, in a signed app bundle; `unavailable` in `nsh run`'s unbundled host and in an app embedded without `AppOptions::notifications` | The Dock, without a permission |
| iOS | The notification center | The home screen, with the permission |
| Android | The system's, with `POST_NOTIFICATIONS` on Android 13 (`nsh package` declares it for apps granted `notifications`) | No count to set: launchers mark an app that has notifications showing, and the count goes with those shown after it |
| Windows | A toast, shown unless the user turned the app's notifications off in Settings, which is `denied`. Windows has no prompt, so `requestPermission` asks nothing. An app embedded without `AppOptions::notifications` is `unavailable` | The count on the taskbar button, up to `99+`; not shown when the taskbar uses small buttons |
| Linux | The desktop's notification daemon (`org.freedesktop.Notifications`): `granted` while one runs, with no prompt, `unavailable` otherwise | The Unity launcher API, on docks that read it (Plasma, Ubuntu's, Dash to Dock); elsewhere nothing shows |
| Web | `Notification`, where the browser shows them from a page (not on Android) | The Badging API, in an installed app |
| Terminal, GPUI | `unavailable` | None |

### Notifications.show

`show` resolves with whether the system took the notification, which it does not without the permission. A notification
shows while the app is in front as it does behind it. Showing another with the same `id` replaces it, and
`Notifications.close(id)` removes it.

`silent: true` shows it without a sound or vibration, as the web's `Notification` does; by default it plays the
system's sound. Apple platforms show it with no sound, Android in a group that does not alert (no sound, vibration or
pop-up banner), Windows with a silent toast, Linux with the daemon's `suppress-sound` hint, and the web passes `silent`
to the browser.

```tsx
await Notifications.show({ id: "sync", title: "Synced", body: "12 new photos", silent: true });
```

`sound` plays a sound the app ships instead of the system's default, so the user tells the app's notifications apart
(a new customer message, say); `silent: true` wins over it. Name a bundled asset, by its path or an imported sound.
`nsh package` copies the app's sounds where the system plays them from: Apple platforms play `.caf`, `.aiff` and `.wav`
files of at most 30 s from `Library/Sounds`, found by file name, so give each sound its own file name; Android plays
`.ogg`, `.mp3` and `.wav` raw resources, one notification channel per sound, whose sound the user can change in the
system's settings; Linux passes the file to the daemon (`sound-file`). Windows (an unpackaged app), the web, and a
platform that cannot find the sound play the default.

```tsx
import ding from "./sounds/message.caf";

await Notifications.show({ id: "chat:42", title: "Ada", body: "Are you there?", sound: ding });
```

`icon` shows an image beside the text, such as the sender's photo, so the user sees who or what a notification is
about: an imported image, a file path, a `blob:` or `data:` URL, or one from the network, which the app needs the
[`network`](../docs/sandbox-and-capabilities.md#network) capability for as an `Image` does. Rust passes the same to
`Notification::icon`.

```tsx
await Notifications.show({ id: "chat:42", title: "Ada", body: "Are you coming?", icon: room.avatar });
```

| Platform | Where the icon shows |
| --- | --- |
| macOS, iOS | A thumbnail beside the text, larger once the user expands the notification. The app's icon stays |
| Android | The large icon |
| Windows | A square before the text |
| Linux | Up to the desktop: some show it in place of the app's icon, some show none |
| Web | Beside the text in Chrome, Edge and Firefox. Safari shows none |

The notification waits for its icon, so one from the network shows it later: pass a file or a `blob:` URL the app has
already to show it at once. When the icon does not load, the notification shows without it. The image shows as it is;
for a round portrait, pass a round one.

`actions` adds buttons to the notification, each with the `id` the app knows it by and the `label` it says. `press`
reports the one pressed as its `action`. Pressing a button brings the app to the front and removes the
notification. As with a press of the notification itself, it starts an app that has ended, except on Linux.

```tsx
await Notifications.show({
  id: "chat:42",
  title: "Ada",
  body: "Are you coming?",
  actions: [
    { id: "reply", label: "Reply" },
    { id: "mute", label: "Mute" },
  ],
});

Notifications.on("press", ({ id, action }) => {
  if (action === "reply") openReply(id);
  else if (action === "mute") mute(id);
  else openChat(id);
});
```

```rust
use nsh_core::{notifications::Notification, prelude::*};

let notification = Notification::new("chat:42", "Ada", "Are you coming?")
    .action("reply", "Reply")
    .action("mute", "Mute");
show_notification(notification).await;

let press = next_notification_press().await;
match press.action.as_deref() {
    Some("reply") => open_reply(&press.id),
    Some("mute") => mute(&press.id),
    _ => open_chat(&press.id),
}
```

| Platform | Buttons |
| --- | --- |
| macOS | On the notification, or in its menu when there are several |
| iOS | Once the user expands the notification |
| Android | Up to three, under the text |
| Windows | Up to five, under the text |
| Linux | Where the desktop's notification daemon shows them (its `actions` capability) |
| Web | None: browsers show them only for a service worker's notifications |

Put the important ones first. The notification shows either way, so let pressing the notification itself lead to what
the buttons do.

### Notifications.closeAll

`closeAll()` removes every notification the app showed, shown or waiting to show. Call it when the user signs out, so
what the notifications said goes with the account. On Apple platforms, Windows and Android the system's notification
center keeps notifications across runs, and `closeAll()` removes the ones NSH showed there, an earlier run's included,
while an embedding app's own notifications stay. On Linux and the web it removes those the running app showed.

```tsx
async function signOut() {
  await Notifications.closeAll();
  Notifications.setBadge(0);
}
```

### Notifications.on

`press` reports the `id` of the notification the user pressed, and the `action` of the button they pressed on it, `null`
for the notification itself. A press can start the app: it waits for the first
listener, so listen when the app starts, and keep what the press opens in the `id`. On Android an embedding app's
activity passes its intents to `NshView.handleNotificationIntent`, in `onCreate` and `onNewIntent`; presses of the
notifications other code showed (a push service's SDK's) go to the handler Rust code sets with
`nsh::notifications::set_foreign_handler` ([Android](../docs/android.md#notifications-from-other-code)), never to
`press`. On Apple platforms an
embedding app that has a notification center delegate keeps it, and its delegate gets the presses; otherwise remote
notifications and those other native code scheduled go to the handler Rust code sets with
`nsh_platform_apple::notifications::set_foreign_handler` ([iOS](../docs/ios.md#notifications-from-other-code)), never to
`press`. On Linux a press reaches
only the running app: one left on screen after the app exits does nothing.

On Windows, pressing a notification brings a focusable app window to the foreground, preferring an unminimized window and restoring a minimized one if none is open on screen.
Hidden windows stay hidden, and the app still receives `press` when there is no window to activate: the window it then shows, as an app the press started does, comes to the front.

On Linux, a press runs the standalone app's [`Application.on("reopen")`](./nsh-desktop.md#application) listeners before `press`: focus the app's window there, as for a second launch. Without a listener, no window comes to the front.

On Android, an embedding app's activity passes its intent in `onCreate` only when `savedInstanceState` is `null`: an
activity made again has the intent of a press reported before, and the app would get it twice.

### Notifications.permission

`permission()` answers without asking, `requestPermission()` shows the system's prompt the first time. Both resolve with
`"default"` (not asked yet), `"granted"`, `"denied"` (only the system's settings change it; [`AppSettings.open`](./nsh-mobile.md#appsettings) of `nsh/mobile` takes the user there) or `"unavailable"`. On Apple
platforms `requestPermission()` resolves with the permission the system's settings hold once it has asked: `"denied"` for
an app the user turned notifications off for.

## MediaSession

`MediaSession` publishes what the app plays and connects transport actions from the lock screen, Control Center, the
notification shade and hardware or Bluetooth headset media keys, with the shape of the W3C's `navigator.mediaSession`:

```tsx
import { AudioPlayer, MediaSession } from "nsh";

const player = new AudioPlayer("https://cdn.example.com/episode-12.mp3");

MediaSession.metadata = {
  title: "Episode 12: Layout Engines",
  artist: "Native Shell",
  album: "Field Notes",
};
MediaSession.playbackState = "playing";

MediaSession.setActionHandler("play", () => {
  void player.play();
  MediaSession.playbackState = "playing";
});
MediaSession.setActionHandler("pause", () => {
  player.pause();
  MediaSession.playbackState = "paused";
});
MediaSession.setActionHandler("stop", () => {
  player.pause();
  void player.seek(0);
  MediaSession.playbackState = "none";
  MediaSession.metadata = null;
});
```

Rust code calls `media_metadata`, `set_media_metadata`, `media_playback_state`, `set_media_playback_state`,
`set_media_action_handler` and `clear_media_action_handler` of `nsh_core::prelude` (types `MediaMetadata`,
`MediaSessionPlaybackState` and `MediaSessionAction`).

An app that declares `"capabilities"` in `nsh.json` grants `"mediaSession": true`
([Sandbox and capabilities](../docs/sandbox-and-capabilities.md#mediasession)). Embedded views (`AppView`, `NshAppView`,
`NshView`, embedded `createPlayer`) leave their host app's media session alone; standalone apps and top-level web pages
publish to the system. On the web, `MediaSession`'s binding and encoder are split out of the main Wasm module when the
app does not import it.

| Platform | Integration |
| --- | --- |
| macOS, iOS | `MPNowPlayingInfoCenter` and `MPRemoteCommandCenter` (`MediaPlayer.framework`, loaded on first use); on iOS, promotes an ambient `AVAudioSession` to `.playback` while active |
| Android | `android.media.session.MediaSession` and a silent `Notification.MediaStyle` notification (no foreground service) |
| Windows | `SystemMediaTransportControls` (`ISystemMediaTransportControlsInterop`) attached to the app's top-level window |
| Linux | MPRIS v2.2 (`org.mpris.MediaPlayer2` and `org.mpris.MediaPlayer2.Player`) on the session D-Bus |
| Web | `navigator.mediaSession` |
| Terminal, GPUI | Clean no-op (`metadata` and `playbackState` still read back in-process) |

### MediaSession.metadata

`MediaSession.metadata` holds `{ title: string; artist?: string; album?: string }` or `null`. Assigning `null` clears
the published track metadata.

### MediaSession.playbackState

`MediaSession.playbackState` is `"playing"`, `"paused"` or `"none"` (`"none"` at start). Set it alongside your audio or
video player so system transport controls show the matching play or pause button and route toggle keys accurately.

### MediaSession.setActionHandler

`MediaSession.setActionHandler(action, handler)` registers or clears (`null`) the callback for `"play"`, `"pause"` or
`"stop"`. Registering another handler for the same action replaces the previous one. Clearing every handler alongside
`metadata = null` and `playbackState = "none"` releases the platform media session.

## UrlScheme

`UrlScheme` reports the links that open the app: URLs of the schemes the app claims in `nsh.json`, such as
`myapp://orders/42` from a web page's "Open in the app" button or a browser that finishes a sign-in. The app claims its
schemes once, and `nsh package` declares them to the system:

```json
{ "schemes": ["myapp"] }
```

```tsx
import { UrlScheme } from "nsh";

UrlScheme.on("open", ({ url }) => {
  const link = new URL(url);
  if (link.host === "orders") openOrder(link.pathname.slice(1));
});
```

`open` reports every link the system hands the app, at launch and while it runs. A link that comes while nothing
listens, the one that launched the app included, waits for the next listener (up to 16, the oldest dropped), so listen
when the app starts or once the screen that handles links is ready. Rust code awaits `next_url_scheme_open()` of
`nsh_core::prelude`; every call waiting when a link comes gets it. A task that called it listens for as long as it
lives: its next call first gets the links that came since its last one (the last 16 at most), so a loop hears every
link, even those that came while it handled the one before. Await it in a loop, or in a task that ends once it stops
listening; a task that calls it again much later gets every link that came meanwhile. A listener that starts later does
not get the links that came before it, except those that came while nothing listened. A Rust app's generated code
passes its schemes to its root (`Root::url_schemes`).

A native module that waits for one link, such as a sign-in session waiting for the provider to redirect back to
`myapp://signed-in`, awaits `next_url_scheme_open_for("myapp")` instead. While it waits, the next link of that scheme
goes to it alone: `open` listeners and `next_url_scheme_open()` do not hear it, and `url()` does not change. Links of
other schemes, and the scheme's links before and after the wait, reach the app as usual. Call it before opening the
page that will send the link back, since the wait starts with the call; dropping its answer ends the wait. The wait
takes every link of the scheme, so give callbacks a scheme of the app's own: waiting for `https` would take all of the
app's web links meanwhile.

```rust
use nsh_core::prelude::*;

spawn(async {
    let callback = next_url_scheme_open_for("myapp");
    open_url("https://accounts.example.com/authorize?...").await;
    let url = callback.await; // myapp://signed-in?code=...
});
```

A link is input from outside the app: any page or app can open `myapp://` with any path and query. Check what a
link asks for before acting on it (an id that exists, an action the user confirms), as for any other input. NSH only
lets through links of the app's own schemes, at most 16 KB long, and never navigates on its own: what a link opens is
the app's.

A scheme is a letter followed by letters, digits, `+`, `-` or `.`, compared in lower case. The schemes of the web,
files and the system's apps (`http`, `https`, `file`, `mailto`, `tel`, `sms`, ...) are refused when the app is built.

| Platform | How the app claims its schemes |
| --- | --- |
| macOS | `CFBundleURLTypes` in the app's `Info.plist`; the system opens the app, or hands the link to the one that runs |
| iOS, Mac Catalyst | `CFBundleURLTypes` in the app's `Info.plist`; the link that launched the app and those that come while it runs |
| Android | An `ACTION_VIEW` intent filter in the manifest `nsh package` writes; the activity runs as `singleTask`, so a link reaches the running app |
| Windows | The app, under `HKEY_CURRENT_USER\\Software\\Classes`, each time it starts; an [MSIX](../docs/packaging.md#msix) package's manifest (`windows.protocol`). A second launch hands its URL to the running app |
| Linux | The app: its desktop entry in `~/.local/share/applications` (`<app id>.desktop`) with `x-scheme-handler/<scheme>`, written when it starts. An entry an installer put there for this executable is kept, with the schemes it lacks added; one for another copy of the app is left alone. The app becomes a scheme's default handler only where no application handles it yet. `nsh run` registers the development host the same way. A second launch hands its URL to the running app |

### Web links

An app also claims web links: `https` links of its own sites that open it, Universal Links on iOS and macOS and App
Links on Android. A link such as `https://example.com/orders/42` in an email, a chat or a search result then opens the
app where it is installed, and the web page everywhere else. It reaches the same `open` listener as a scheme's link, so
one listener handles both, and on the web the same address is the page's own (`UrlScheme.url()`).

```json
{
  "links": [
    { "host": "example.com", "paths": ["/orders/*", "/invite"] },
    { "host": "*.example.com" }
  ]
}
```

- `host` is a domain name, compared in lower case (an internationalized name may be written as is), or `*.` and one
  for its subdomains: `*.example.com` does not cover `example.com` itself, so list both. No scheme, port, path or IP
  address.
- `paths` lists the paths of the host that open the app: a whole path (`/invite`), or the start of one ending in `*`
  (`/orders/*`, which takes `/orders/42` but not `/orders`). `*` comes only at the end. Paths compare with their case,
  after percent-decoding the link's (`/café/*` takes `/caf%C3%A9/1`): write them decoded, with no query or fragment.
  Without `paths`, every path of the host opens the app, so a site whose app shows only some of its pages lists them:
  the others (`/blog`, `/login`) keep opening in the browser.

NSH lets through the `https` links of these hosts and paths only, with no port or user name, wherever they come from:
another app can send any URL to the Android activity, and the core drops what the app does not claim. As with a scheme,
anyone can make such a link, so check what it asks for. A link `nsh` cannot read whole (a key of a newer NSH, a path of
another form, `"paths": []`) is left out with a warning, never claimed in part.

The site proves that the app is its own, over HTTPS and without a redirect:

- `/.well-known/apple-app-site-association` names the app as `<team id>.<app id>`, with `components` that match
  `paths` (`{ "/": "/orders/*" }`): iOS checks the paths there, NSH checks `paths`, and a link reaches the app only when
  both take it.
- `/.well-known/assetlinks.json` names the package and the SHA-256 fingerprint of its signing certificate.

Until it does, the system opens the links in the browser.

| Platform | How the app claims its links |
| --- | --- |
| iOS | `applinks:<host>` in the `com.apple.developer.associated-domains` entitlement `nsh package` signs the app with, after those `ios.entitlements` lists; a device build's provisioning profile must grant Associated Domains. The link that launched the app and those that come while it runs |
| macOS | The same entitlement, which macOS honors only under a provisioning profile: an unsigned or ad hoc signed app (`nsh package` without `--sign`, or `--sign -`) leaves it out, so list it in `macos.entitlements` and sign the app with a profile that grants it. The app then takes the links |
| Android | An `ACTION_VIEW` intent filter with `android:autoVerify="true"` for each link, with its host as an `https` host and each path as an `android:path` (or `android:pathPrefix` for one ending in `*`), which Android verifies as the app installs; the activity runs as `singleTask`, so a link reaches the running app |
| Web | The page is the link: `nsh package` leaves `links` out, with a warning |
| Windows, Linux | No app links: the browser opens them, and `nsh package` leaves `links` out, with a warning |

A Rust app's generated code passes the links to its root (`Root::links`).

`nsh test` hands a test's app links: `App.open(entry, { url })` launches the app with one, and
`app.openWithUrl(url)` opens one while it runs, both headless.

An app that embeds NSH owns its schemes and hands a URL to its view: `AppView.open_url` (Linux, iOS), `NshAppView.openURL`
(Swift), `NshView.openUrl` or `NshView.handleUrlSchemeIntent` (Android). A Universal Link reaches the embedding app's
`scene(_:continue:)` as an activity: hand its `webpageURL` to `NshAppView.openURL` too, which checks it against the
links the app claims.
On Android, the activity hands over its intent in `onNewIntent`, and in `onCreate` only when `savedInstanceState` is
`null`: an activity made again has the intent of a link opened before.

### UrlScheme.url

`url()` is the app's address and `setUrl(url)` sets it, so an app gives its pages addresses on every platform:

```ts
const UrlScheme: {
  on(event: "open", listener: (event: { url: string }) => void): () => void;
  /** The address moved without the app moving it (the web's back and forward, an address the user typed). */
  on(event: "change", listener: (event: { url: string; reason: "back" | "forward" | "address" }) => void): () => void;
  /** The app's address, or null when it has none. */
  url(): string | null;
  /** Sets the address of the page shown; the app's pages stay as they are. */
  setUrl(url: string, options?: { history?: "replace" | "push" }): void;
};
```

| Platform | `url()` | `setUrl(url)` |
| --- | --- | --- |
| The web, the app the whole page | The page's address: the one it loaded, what `setUrl` set, or the entry's the browser's back went back to | Replaces the current history entry's address, resolved as `history.replaceState` resolves it (against the page's `<base href>`), after the entries of the pages pushed or popped in the same turn; with `history: "push"`, an entry of its own after it, as `history.pushState` makes one (below) |
| The native platforms, and the web in an iframe | The last link that opened the app (the link that launched it also comes as the first `open`), or what `setUrl` set after it; `null` before either | Keeps the URL for `url()`, with `history: "push"` too (there is no history to push to); on iOS and macOS, an app that opts in also gives it to the system ([below](#handoff)) |

A URL that is not a string, longer than 16 KiB or with whitespace is a `TypeError`, and so on the web, when the app is
the whole page, is one that is not a URL of the page's origin. The app keeps one address, which Rust reads too, and `url()` reads it as it is: a link,
Rust's `set_app_url` and `setUrl` show at once. On the platforms
above, the link that launched the app is there before its code runs, so the first `url()` reads it, and it also comes as the first `open`
(on macOS the app's code starts while the system is still launching it, so that link can come after the first `url()`:
the first `open` always brings it)
(on the web the page's address is there from the start). Every page pushed
on a shown stack keeps its own history entry on the web, so the browser's back goes back in the app: the stack's pages
go back and the address becomes the entry's, with no `open`, as for any page the app pops (a page the app keeps, with
`popOnBack={false}` or `onBackPress`, keeps its entry and address). A forward to a page the stack no longer has, and
an entry of an earlier load of the page (a reload keeps them), come as `open` with the entry's address, as a link: the
app shows the page it names, as below, and an app that shows nothing for it stays where it is. An app that builds its
first routes from `url()`, sets the top
page's address in its stack's [`onChange`](../elements/nav-stack.md) and shows the pages a link names has addresses for
its pages everywhere:

```tsx
import { UrlScheme } from "nsh";
import { NavStack, createNavStack } from "nsh/base";

// A route is "" (the inbox) or a message's id: strings, so the routes of an address equal those shown.
type Route = string;

function routesOf(url: string | null): Route[] {
  const id = url && new URL(url, "https://app.invalid/").searchParams.get("message");
  return id ? ["", id] : [""];
}

// "." is the page's own path, without a query.
const urlOf = (route: Route) => (route ? `?message=${encodeURIComponent(route)}` : ".");

const nav = createNavStack<Route>(routesOf(UrlScheme.url()));

// A link, and on the web a forward the stack cannot reach by going back.
UrlScheme.on("open", ({ url }) => nav.setRoutes(routesOf(url)));

export function App() {
  return (
    <NavStack
      state={nav}
      style={{ flex: 1 }}
      onChange={({ routes }) => UrlScheme.setUrl(urlOf(routes[routes.length - 1]))}
    >
      {(route) => (route ? <Message id={route} /> : <Inbox onOpen={(id) => nav.push(id)} />)}
    </NavStack>
  );
}
```

Rust code awaits `app_url()` and calls `set_app_url(url)` of `nsh_core::prelude`, beside `next_url_scheme_open()`; the
same address as `url()` and `setUrl`, and `set_app_url` returns an error for the URLs `setUrl` throws for. On the web it
resolves a URL against the page's base, as `setUrl` does, and one of another origin than the page's is an error.

An address that is a place of its own in the app, with no page pushed for it (a tab, a filter or sort in the query, a
split view's selected row), is set with `history: "push"`, so the browser's back goes back to the address before it
instead of leaving the page. The app hears that back and the forward after it as
[`change`](#urlschemeonchange):

```tsx
function selectTab(tab: Tab) {
  current.set(tab);
  UrlScheme.setUrl(`?tab=${tab}`, { history: "push" });
}
UrlScheme.on("change", ({ url }) => current.set(tabOf(url)));
```

A push is an entry at the pages shown, after the current one, and drops the browser's forward entries, as
`history.pushState` does. In the turn that pushes a page, the address goes to the page's entry, with no entry of its
own (as `onChange` sets it); in the turn that pops one, it is an entry after the one the back lands on. Pushing the
address shown makes no entry, and in one turn the last address wins and a push wins over a replace. `history` of
another value is a `TypeError`. Rust calls `set_app_url_with(url, HistoryBehavior::Push)` (`nsh_core::url_scheme`).

#### Handoff

On iOS and macOS an app gives its address to the system with `nsh.json` `"handoff": true` (an embedding app sets `NshAppView.handoff`, or `handoff` in the Rust options): the address `setUrl` sets becomes the current `NSUserActivity`, which Handoff continues on the user's other devices. An `http(s)` address is a web page, which the other device opens in its browser. Any other absolute address is continued by the app itself on the other device (Handoff pairs apps signed by the same team), as a link to `open` (a scheme of `schemes`); `nsh package` declares its activity type, `<id>.url`, in `NSUserActivityTypes`. A relative address stays the app's. Android has no outgoing counterpart of App Links, and keeps the address for `url()` only.

### UrlScheme.on("change")

`change` reports a move of the app's address that the app did not make and that its pages do not account for, with the
address and what moved it. `url()` reads the address already, and the app shows what it names:

```tsx
// The tab is in the address (`?tab=live`); a back or forward to another tab's entry shows that tab.
UrlScheme.on("change", ({ url }) => tab.set(tabOf(url)));
```

| `reason` | When (on the web, the app the whole page) |
| --- | --- |
| `"back"`, `"forward"` | The browser's back or forward went to an entry of the same pages with another address (an address the user typed), or a back popped pages and left an address the app did not set as it answered (no `onChange` sets one) |
| `"address"` | The user gave the page an address of the app's, a `#fragment` typed in the address bar: a new entry after the current one, with the app's pages as they are |

What the stack accounts for stays as it is: a back that pops pages is the stack's (`onChange`), a forward to a page the
stack no longer has is `open`, and the app's own `setUrl` is no `change`. Moves that come while nothing listens are not
kept: `url()` has them. The native platforms, GPUI hosts and terminals have no history of addresses, so `change` comes
only on the web. Rust code awaits `next_app_url_change()` of `nsh_core::prelude`, an `AppUrlChange` with the `url` and
its `reason`.

## Sound

Two primitives make sound, one for each kind of audio. A `Sound` is a short clip (a tap, a notice, an alert) decoded
once into memory and played any number of times, overlapping, starting within a frame of the call: load it ahead,
play it in the handler. An `AudioPlayer` streams long audio (a voice message, music, a recording) from its source as
it plays, with a player's state: position, duration, pause, seek, rate and loop. macOS and iOS play with AVFoundation
(`AVAudioEngine` for sounds, `AVPlayer` for players; on iOS the audio session is `ambient`, mixing with other apps'
audio and following the silent switch), Windows with XAudio2 and Media Foundation, Android with `SoundPool` and
`MediaPlayer`, Linux with GStreamer for sounds and GTK's media streams for players (which keep a player's rate at 1), and the web with the Web Audio API and an
audio element (sound starts after the user's first gesture on the page). Check `Sound.available()` where the platform may have no sound; there `load`
and `play()` fail with `"unavailable"`. Rust code calls `load_sound` and `audio_player` of `nsh_core::prelude`; TSX
imports `Sound` and `AudioPlayer` from `nsh`.

On Android a player pauses when the headphones are unplugged or a Bluetooth headset disconnects: its `state` becomes
`"paused"`, and `play()` goes on.

```tsx tabs
import { AudioPlayer, Sound } from "nsh";
```

```rust tabs
use nsh_core::prelude::*; // load_sound, audio_player, Sound, AudioPlayer
```

```ts
declare class Sound {
  static available(): Promise<boolean>;
  static load(src: string | Uint8Array): Promise<Sound>;
  play(options?: { volume?: number; rate?: number }): void;
  stop(): void;
  readonly duration: number;
  dispose(): void;
}

declare class AudioPlayer {
  constructor(src: string, options?: { volume?: number; rate?: number; loop?: boolean });
  static available(): Promise<boolean>;
  on(event: "load", listener: (load: { duration: number }) => void): () => void;
  on(event: "progress", listener: (progress: { currentTime: number; duration: number }) => void): () => void;
  on(event: "buffer", listener: (buffer: { buffering: boolean }) => void): () => void;
  on(event: "end", listener: () => void): () => void;
  on(event: "error", listener: (error: { code: AudioErrorCode; message: string }) => void): () => void;
  play(): Promise<void>;
  preload(): void;
  pause(): void;
  seek(seconds: number): void;
  volume: number;
  rate: number;
  loop: boolean;
  readonly currentTime: number;
  readonly duration: number;
  readonly state: "idle" | "loading" | "playing" | "paused" | "ended";
  dispose(): void;
}

type AudioErrorCode =
  | "not-allowed" | "network" | "decode" | "not-supported"
  | "quota-exceeded" | "unavailable" | "failed";
```

| TSX | Rust |
|---|---|
| `await Sound.available()` | `audio_available().await -> bool` |
| `await Sound.load(src)` | `load_sound(src).await -> Result<Sound, AudioFailure>` |
| `sound.play({ volume, rate })` | `sound.play(volume, rate)` |
| `new AudioPlayer(src, options)` | `audio_player(src, settings) -> AudioPlayer` |
| `player.on("progress", ...)` | `player.next().await -> Option<AudioEvent>` |
| `player.play()` / `pause()` / `seek(s)` | `player.play()` / `pause()` / `seek(duration)` (dropping it closes it) |

### Sound.load

Loads a sound from an imported audio file (`import click from "./sounds/click.wav"`: the import is the file's
`asset:/` URL, and the file ships with the app), a `file:` URL, a `data:` URI, a `blob:` URL, an `http(s)` URL
the app's `network` capability grants or, on Android, a MediaStore item (`content://media/…`, granted by
`mediaLibrary`), or from a sound file's bytes (a `Uint8Array` the app made or downloaded; in
Rust also bytes it embeds, `load_sound(include_bytes!("tick.wav"))`), and decodes it into memory. The bytes' format
(WAV, AAC, MP3, ...) is read from the bytes themselves. A source the engine loaded already is shared, and so are equal
bytes: two components loading the same click cost one decode. The sound is freed by `dispose()`, or when what loaded it goes (a
component unmounts). A sound is at most 8 MB encoded and 5 seconds long, and an app holds at most 64 sounds and 16 MB
of decoded audio at once; past them `load` rejects with `code` `"ERR_NSH_QUOTA_EXCEEDED"`. Longer audio is an
`AudioPlayer`'s.

### Sound.play

Starts a play over the ones playing (up to 32 at once; past them the oldest stops) at `volume` (0 to 1) and `rate`
(0.5 to 2; the pitch goes with it). It returns nothing and never fails for a device that is muted or has no output:
that is silence. A value out of range throws a `RangeError`. `stop()` stops every play of the sound.

```tsx
import { Sound, View } from "nsh";
import tapFile from "./sounds/tap.wav";

const tap = await Sound.load(tapFile);

function Key(props: { label: string }) {
  return <View onPress={() => tap.play({ volume: 0.6 })}>{props.label}</View>;
}
```

### AudioPlayer

A player takes an asset, a `file:` URL, a `data:` URI, a `blob:` URL (it can be revoked from `load` on) or an
`http(s)` URL `network` grants. It loads nothing until `play()` or `preload()`. Its `state` and `currentTime` follow the platform's reports:
`load` comes once it knows its duration (`Infinity` for a live stream), `progress` about four times a second while it
plays and after a seek, `buffer` when it waits for data, `end` when it played to its end (a player that loops starts
again instead). `play()` resolves once it plays and rejects as `error` reports a failure. A player stops with
`dispose()`, or when what made it goes: keep it as long as it plays.

```tsx
import { AudioPlayer, signal } from "nsh";

const position = signal(0);
const voice = new AudioPlayer("https://example.com/messages/42.m4a");
voice.on("progress", ({ currentTime }) => position.set(currentTime));
voice.on("end", () => position.set(0));
await voice.play();
```

```rust
use nsh_core::{audio::{AudioEvent, PlayerSettings}, prelude::*};

async fn play_message(url: &str) {
    let mut player = audio_player(url, PlayerSettings::default());
    player.play();
    while let Some(event) = player.next().await {
        if event == AudioEvent::Ended {
            break;
        }
    }
}
```

### Formats

Sounds and players play what the platform decodes. WAV and AAC (`.m4a`) play everywhere and suit sounds; AAC and MP3
suit players.

### Embedding apps

An app that embeds NSH and plays sound its own way gives the engine an `AudioBackend` (`nsh_core::audio`,
`EngineConfig::audio`): it receives every `AudioCommand` with the `AudioSink` of the sound or player it is about,
which it reports to from any thread. The platform plays nothing then.

### Tests

`nsh test` plays to a fake speaker in headless runs: sounds decode as WAV (their length from the header), players play
a minute of their source at once, `app.endAudio()` brings the playing players to their end, and `app.audio()` lists
what the app asked (`load`, `play`, `open`, `resume`, `seek`, ...). See [Testing](../docs/testing-and-trace.md).

> [!NOTE]
> When your app declares `capabilities` in `nsh.json`, sound must be granted with `"audio": true`. Without it
> `Sound.load` rejects and `new AudioPlayer` throws an `Error` whose `code` is `"ERR_ACCESS_DENIED"`, `permission`
> `"audio"` and `resource` the source. In Rust, the load or player fails with `not-allowed`. See
> [Sandbox and capabilities](../docs/sandbox-and-capabilities.md).

## Storage

The storage API keeps the app's data on the device: strings by string key, still there the next time the app starts. Use it for settings, drafts, the last tab the user had open, a cache of what the server sent — any state that should outlive the app's process. Rust code uses `nsh_core::storage::Storage`, TSX imports `Storage` from `nsh`; both read and write the same entries, so an app with a Rust entry and a TSX entry sees one set of data.

```tsx tabs
import { Storage } from "nsh";
```

```rust tabs
use nsh_core::storage::Storage;
```

```ts
const Storage: {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
  removeItem(key: string): Promise<void>;
  keys(): Promise<string[]>;
  clear(): Promise<void>;
  on(event: "change", listener: (change: { key: string | null; value: string | null }) => void): () => void;
};
```

| TS | Rust (`nsh_core::storage::Storage`) |
|---|---|
| `await Storage.getItem(key)` | `Storage::get_item(key) -> Option<String>` |
| `await Storage.setItem(key, value)` | `Storage::set_item(key, value) -> Result<(), StorageFull>` |
| `await Storage.removeItem(key)` | `Storage::remove_item(key)` |
| `await Storage.keys()` | `Storage::get_all_keys() -> Vec<String>` |
| `await Storage.clear()` | `Storage::clear()` |
| `Storage.on("change", listener)` | `Storage::on_change(f)` |

The Rust functions are synchronous, as the entries are in memory: call them where components run (their bodies, handlers and tasks).

Each app has a storage of its own, up to 5 MB of keys and values. Calls run in the order the app makes them, so a `getItem` after a `setItem` sees the new value without waiting for the write. Reads come from memory; writes go to the disk in the background, a few at a time.

In TSX, the promise of `setItem`, `removeItem` and `clear` resolves once the change is on the disk, so what you awaited is still there after a crash. It rejects when the disk cannot be written (it is full, or the directory is read-only), with the I/O error's `code` (`"ENOSPC"`, `"EACCES"`): the change then stays in memory for as long as the app runs, and the next change tries to write both. Each `await` waits for the disk, usually a few milliseconds: to save many keys, start the calls together and wait for them all with `Promise.all`, which writes them at once. The Rust functions return before the write, and an error writing the disk is logged.

| Platform | Where the data is kept |
|---|---|
| iOS | `Library/Application Support/nsh/<app id>/storage.json` in the app's container |
| Android | `files/nsh/<app id>/storage.json` in the app's private directory |
| macOS | `~/Library/Application Support/<app id>/storage.json` |
| Windows | `%APPDATA%\<app id>\storage.json` |
| Linux | `$XDG_DATA_HOME/<app id>/storage.json` (`~/.local/share/…`) |
| Web | The browser's `localStorage`, under keys named after the app id (`nsh:com.example.todo:…`) |

Next to `storage.json`, a `storage.log` holds the changes made since the file was last written: a change is appended there, so changing one key never rewrites the others, and the file is rewritten when the log grows past it and when the app quits. Back up or move both together.

A `storage.json` that is damaged is kept as `storage.json.corrupt` next to it (its log as `storage.log.corrupt`), and the app starts with an empty storage; one that cannot be read leaves the app's changes in memory, so the file is never replaced, and their promises reject.

On the web, the app's other tabs share its storage: what one of them sets, removes or clears, the others read from then on, and hear as [`change`](#storageon). Windows of a desktop app share it the same way. A value the browser refuses to keep (its own quota, or site data the user blocked) is refused as one past 5 MB is.

The app id is the `id` in `nsh.json`, and it travels with the app: `nsh build` and `nsh package` write it next to the bundle, the dev server sends it, and a signed package carries the one its release key's certificate vouches for. So every app keeps its own data with no setting, wherever it runs; an app without an id keeps it under `default`. An embedding app can choose another place (see [Embedding on iOS](../docs/ios.md) and [Embedding on Android](../docs/android.md)).

### Storage.getItem

```ts
getItem(key: string): Promise<string | null>;
```

Resolves with the value of `key`, or `null` when it has none. Rust: `Storage::get_item(key)`, `None` when it has none.

```tsx tabs
const theme = (await Storage.getItem("theme")) ?? "system";
```

```rust tabs
let theme = Storage::get_item("theme").unwrap_or_else(|| "system".into());
```

### Storage.setItem

```ts
setItem(key: string, value: string): Promise<void>;
```

Sets `key` to `value`, replacing what it held. Rejects with an `Error` whose `code` is `"ERR_NSH_QUOTA_EXCEEDED"` when the storage would grow past 5 MB, or when the browser refuses to keep the value on the web; the value is not kept then. Rust: `Storage::set_item(key, value)`, which returns `Err(StorageFull)` then. In TSX it also rejects when [the disk cannot be written](#storage), with the I/O error's `code`. Values are strings: keep structured data as JSON (`serde_json::to_string` in Rust, `JSON.stringify` in TSX) and read it back (`serde_json::from_str`, `JSON.parse`).

```tsx tabs
Storage.setItem("draft", JSON.stringify({ title: title(), body: body() }));
```

```rust tabs
let draft = serde_json::json!({ "title": title.get(), "body": body.get() });
if let Err(full) = Storage::set_item("draft", draft.to_string()) {
    log::warn!("{full}");
}
```

### Storage.removeItem

```ts
removeItem(key: string): Promise<void>;
```

Removes `key` and its value. Removing a key that has no value does nothing. Rust: `Storage::remove_item(key)`.

### Storage.keys

```ts
keys(): Promise<string[]>;
```

Resolves with every key, in order. Rust: `Storage::get_all_keys()`.

### Storage.clear

```ts
clear(): Promise<void>;
```

Removes every key of the app, such as when the user signs out. Rust: `Storage::clear()`.

### Storage.on

```ts
on(event: "change", listener: (change: { key: string | null; value: string | null }) => void): () => void;
```

Calls `listener` each time the storage is changed elsewhere: by another tab of the app on the web, or by another window or view of the app that shares its storage. `key` is the key changed, `null` when every key was removed; `value` is what it holds now, `null` when it was removed. `getItem` already reads the new value when the listener runs. The app's own changes in this tab or window do not come, nor a change that leaves an entry as it was, and changes made while nothing listened are not kept: read what you need when you start listening. Returns a function that stops listening; a listener a component adds stops with the component. Rust: `Storage::on_change(f)`, which runs `f` with a `StorageChange` (`key()`, `value()`) while the current owner lives.

Use it to keep settings in step across tabs and windows:

```tsx tabs
const theme = signal(await Storage.getItem("theme"));
Storage.on("change", ({ key, value }) => {
  if (key === null || key === "theme") theme.set(value);
});
```

```rust tabs
let theme = signal(Storage::get_item("theme"));
Storage::on_change(move |change| {
    if change.key().is_none_or(|key| key == "theme") {
        theme.set(change.value().map(str::to_owned));
    }
});
```

### Keeping a signal on the device

Read the stored value when the app starts, then write it back whenever the signal changes:

```tsx tabs
import { effect, mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Storage } from "nsh";

const count = signal(0);
const loaded = signal(false);
Storage.getItem("count").then((saved) => {
  count.set(Number(saved ?? 0));
  loaded.set(true);
});
effect(() => {
  if (loaded()) Storage.setItem("count", String(count()));
});

mount(() => (
  <Window id="main">
    <View onPress={() => count.update((n) => n + 1)}>
      <Text>Pressed {count()} times</Text>
    </View>
  </Window>
));
```

```rust tabs
use nsh_core::{storage::Storage, prelude::*};

#[component]
pub fn App() -> impl IntoElement {
    let saved = Storage::get_item("count").and_then(|n| n.parse().ok());
    let count = signal(saved.unwrap_or(0_u32));
    effect(move || {
        if let Err(full) = Storage::set_item("count", count.get().to_string()) {
            log::warn!("{full}");
        }
    });
    view()
        .on_press(move || count.update(|n| *n += 1))
        .child(text(move || format!("Pressed {} times", count.get())))
}
```

## host

`host` reaches the app that embeds NSH: the native app around an `NshAppView` / `NshView`, or on the web the page that runs the player. The app calls the host's functions by name with JSON arguments and listens to the events the host sends. Rust code calls `host_call`, `host_call_with`, `host_post` and `on_host_event` of `nsh_core::prelude`; TSX imports `host` from `nsh`. Both reach the same host, with the same names, capability and error codes, so an app writes its calls once and each host answers them its own way.

```tsx tabs
import { host } from "nsh";
```

```rust tabs
use nsh_core::prelude::*; // host_call, host_call_with, host_post, on_host_event, HostCallOptions, HostError
```

```ts
const host: {
  readonly params: { readonly [key: string]: unknown };
  post(name: string, data?: unknown): void;
  available(): boolean;
  call(name: string, args?: unknown, options?: { timeout?: number }): Promise<unknown>;
  on(event: string, listener: (payload: unknown) => void): () => void;
};
```

### host.available

```ts
available(): boolean;
```

Whether the platform has a host that answers calls. On the web it is `true` when the page gives the player a host ([The host on the web](#the-host-on-the-web)).

```tsx
import { Text } from "nsh";
import { host } from "nsh";

<Text>{host.available() ? "Embedded" : "Standalone"}</Text>;
```

### host.call

```ts
call(name: string, args?: unknown, options?: { timeout?: number }): Promise<unknown>;
```

Calls the host's function `name` with `args` (any JSON value; `null` without one) and resolves with what it returns. `host.call` never throws: every failure rejects the promise, with an `Error` whose `code` says what happened (the message is for people and may change):

| `code` | When |
|---|---|
| `ERR_NSH_HOST_ERROR` | The host's function failed, or the host has no function `name`; the message is the host's |
| `ERR_ACCESS_DENIED` | `name` is not in the app's [`host` capability](#capability); `permission` is `"host"`, `resource` the name |
| `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` | The platform has no host: `host.available()` is `false` |
| `ETIMEDOUT` | The host did not answer in time |
| `ERR_NSH_QUOTA_EXCEEDED` | 1024 calls already wait for the embedding app's answers |

A name that is no valid name (1 to 128 of `A`–`Z`, `a`–`z`, `0`–`9`, `_`, `.`, `:`, `-`, without `..`) rejects with a `TypeError`.

The checks run in this order, so a call fails with the first that applies: a `TypeError` for a name that is not valid, then `ERR_ACCESS_DENIED` for one the app is not granted, then `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` where there is no host. A call the app is not granted rejects with `ERR_ACCESS_DENIED` also where there is no host.

A call waits 30 seconds for the host's answer, then rejects with `ETIMEDOUT`; an answer that comes later is dropped. `options.timeout` sets the wait in milliseconds, `0` for no limit; a timeout so large the clock never gets there (about 1e22 ms) waits without limit too, and a negative, `NaN` or infinite one rejects the call with a `RangeError`. The time is the app's, as its timers': in `nsh test` with a manual clock it moves with the clock.

```ts
const user = (await host.call("getUserInfo")) as { name: string };
const quote = await host.call("quote.refresh", { symbol: "AAPL" }, { timeout: 5000 }).catch((error) => {
  if (error.code === "ETIMEDOUT" || error.code === "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM") return null;
  throw error;
});
```

In Rust, `host_call(name, args)` is an `async fn` to await in a task, settling with `Result<JsonValue, HostError>`. `HostError`'s variants are the failures above (`Failed` with the host's message, `Denied`, `InvalidName`, `Unavailable`, `TimedOut`, `TooManyCalls`), and `code()` gives the same codes. `host_call_with(name, args, options)` takes `HostCallOptions::default().timeout(duration)`, where `Duration::ZERO` waits as long as the host takes.

```rust
// use nsh_core::JsonValue; use serde_json::json; use std::time::Duration;
spawn(async move {
    let user = host_call("getUserInfo", JsonValue::Null).await;
    let options = HostCallOptions::default().timeout(Duration::from_secs(5));
    match host_call_with("quote.refresh", json!({ "symbol": "AAPL" }), options).await {
        Ok(quote) => show(quote),
        Err(HostError::TimedOut { .. } | HostError::Unavailable) => {}
        Err(error) => log::warn!("{error}"),
    }
});
```

### host.post

```ts
post(name: string, data?: unknown): void;
```

Hands `data` to the host's function `name` without waiting for an answer: the host's handler of `name` gets it as it gets calls. Where nothing embeds the app, or the host has no handler of `name`, the post goes nowhere. Where there is a host, a name the app is not granted, or no valid name, throws (`ERR_ACCESS_DENIED`, a `TypeError`). Rust's `host_post(name, data)` returns nothing: it checks the name wherever the app runs, and a refused post is logged and dropped.

```tsx tabs
host.post("analytics.track", { event: "signup" });
```

```rust tabs
// use serde_json::json;
host_post("analytics.track", json!({ "event": "signup" }));
```

### host.on

```ts
on(event: string, listener: (payload: unknown) => void): () => void;
```

Platform events call `listener` with the payload of every `event` the host sends, until the function `host.on` returns is called; a listener added while a component renders stops with the component. Events the host sends before the app starts arrive once it does, so listeners registered at the top level of the app receive them; an event sent before a listener registers is not replayed to it. Read the state the app starts with through `host.call`, and follow its changes with `host.on`.

```ts
const stop = host.on("loginChanged", (payload) => console.log(payload));
// later
stop();
```

In Rust, `on_host_event(event, listener)` runs `listener` with each payload (`&JsonValue`) while the component that added it lives, as `on_key` does. An event that comes while no Rust listener of its name is there, including one the host sent before the app started, is kept until one is added (at most 256, the oldest going first), so a listener added after the app loaded something still receives it; an event a listener already received is not replayed to later ones.

```rust
on_host_event("loginChanged", move |payload| signed_in.set(payload["signedIn"] == true));
```

### Capability

Every function the app calls must be listed in `nsh.json`'s `capabilities.host`: exact names or prefixes ending in `*`, or `true` for all of them. This holds for every app, also one without other `capabilities`: the host's functions are never granted by default. A call that is not granted rejects with `ERR_ACCESS_DENIED` and is logged, a `host.post` of such a name to an embedding app throws the same error, and building an app that imports `host` from `nsh` without `capabilities.host` warns. Events need no grant. See [Sandbox and capabilities](../docs/sandbox-and-capabilities.md#host).

```json
{ "capabilities": { "host": ["getUserInfo", "bridge.*"] } }
```

### The host on the web

On the web the page is the host. `createPlayer`'s `host` option answers the calls, and `player.hostEvent(event, payload)` sends events, for TSX and Rust apps alike:

```js
const player = await createPlayer(container, {
  wasm: "./nsh.wasm",
  host: { call: (name, args) => (name === "getUserInfo" ? { name: "Ada" } : Promise.reject(new Error(name))) },
});
player.hostEvent("loginChanged", { signedIn: true });
```

A published app names its host in `nsh.json`: `web.host` is a JS module in the app's directory, relative to `nsh.json`, exporting `createHost(player)`, which returns the object with `call`. `nsh package --target web` ships it with the site, `nsh run --target web` runs it on the development page, and `nsh test` runs it for the apps its tests open. `web.connect` lists the hosts the host's own requests reach, which the page's Content-Security-Policy allows alongside the app's `capabilities.network`. See [Web](../docs/web.md#the-hosts-functions).

```json
{ "web": { "host": "./host.js", "connect": ["api.example.com"] } }
```

### host.params

The parameters the embedding app set before it started your app, read synchronously from the first line of your code; `{}` when it set none. They stay the same while your app runs: later requests come as events.

```tsx
const conversation = host.params.conversation as string | undefined;
mount(() => (
  <Window id="main">
    {conversation ? <Conversation id={conversation} /> : <Inbox />}
  </Window>
));
```


### Native SDK channel

The native SDK's `send` keeps events until the app listens, up to 256. When the last listener stops during delivery, remaining events keep waiting in order; events sent during shutdown wait for the next loaded app. `host.post(name, data)` delivers data to the native SDK handler, whose `isPost` distinguishes posts from calls.

### The embedding app's side

Each view keeps one channel for every app it loads. Set parameters before loading, send events at any time from any thread, and register handlers by name. Calls and posts require the app's `capabilities.host` grant. Handlers answer once, now or later; an answer that never comes fails the call.

```rust tabs
// Any platform's AppView (GPUI, macOS, Windows, Linux, iOS): its HostChannel.
use serde_json::json;

let host = view.host();
let mut params = serde_json::Map::new();
params.insert("conversation".into(), json!("42"));
host.set_params(params);
// Runs on the engine thread: answer at once, or move the call and answer later from any thread.
host.handle("user.profile", |call| {
    let id = call.data()["id"].clone();
    call.resolve(json!({ "id": id, "name": "Ada" }));
});
host.send("conversation.open", json!({ "id": "43" })).unwrap();
```

```swift tabs
appView.params = ["conversation": "42"]
try appView.loadBundle(at: bundleURL)

// On the main thread; return the answer, or throw to reject the call.
appView.handle("user.profile") { data in
    let id = (data as? [String: Any])?["id"]
    return ["id": id ?? NSNull(), "name": try await profiles.name(of: id)]
}
appView.handle("analytics") { data, _ in analytics.log(data) }
appView.send("conversation.open", ["id": "43"])
```

```java tabs
nsh.setParams(Map.of("conversation", "42"));
nsh.loadAssetBundle("nsh");

// On the UI thread; answer now or later, from any thread.
nsh.handle("user.profile", (data, reply) -> {
    Object id = ((Map<?, ?>) data).get("id");
    profiles.load(id, profile -> reply.resolve(Map.of("id", id, "name", profile.name)),
            error -> reply.reject(error.getMessage()));
});
nsh.send("conversation.open", Map.of("id", "43"));
```

See [Embedding on iOS](../docs/ios.md#talking-to-the-app), [Embedding on Android](../docs/android.md#talking-to-the-app) and [GPUI](../docs/gpui.md).

> [!NOTE]
> Native SDK calls and posts use the same [`host` capability](../docs/sandbox-and-capabilities.md#host) as platform calls. A Rust app's `host_call`, `host_post` and `on_host_event` reach the same handlers and events, on every platform.

## keymap

The keymap binds the app's keyboard shortcuts: a keystroke such as `"mod+k"` and the function it runs. Rust code calls `on_key`, `on_key_with` and `key_label` from `nsh_core::prelude`; TSX imports `keymap` from `nsh`. Both take the same keystrokes and follow the same rules.

```tsx tabs
import { keymap } from "nsh";
```

```rust tabs
use nsh_core::prelude::*; // on_key, on_key_with, KeyOptions, key_label
```

```ts
const keymap: {
  bind(keystroke: string, handler: (e: { keystroke: string }) => void, options?: KeyBindingOptions): () => void;
  bind(bindings: Record<string, (e: { keystroke: string }) => void>, options?: KeyBindingOptions): () => void;
  label(keystroke: string): string;
  keystrokesFor(name: string): string[];
  bind(keystroke: string, action: string | null, options?: { context?: string }): void;
  load(table: string | KeymapSection[]): void;
  onAction(name: string, handler: (e: ActionEvent) => void): () => void;
};

interface KeyBindingOptions {
  scope?: "window" | "app";
  when?: "always" | "notEditing";
  repeat?: boolean;
  passThrough?: boolean;
  forFocus?: boolean;
  overFocused?: boolean | "pointer";
}
```

| TS | Rust |
|---|---|
| `keymap.bind(keystroke, handler)` | `on_key(keystroke, handler)` |
| `keymap.bind(keystroke, handler, { scope, when, repeat, passThrough, forFocus, overFocused })` | `on_key_with(keystroke, KeyOptions { scope, when, repeat, pass_through, for_focus, over_focused }, handler)`; `scope` is `KeyScope::Window` (default) or `KeyScope::App`; `when` is `nsh_core::keymap::When` (`Auto`, `Always`, `NotEditing`); `over_focused` is `nsh_core::keymap::OverFocused` (`Never`, default; `Always`, which `true` gives; `Pointer`) |
| `keymap.bind({ … })` | one `on_key` per keystroke |
| `keymap.label(keystroke)` | `key_label(keystroke)` |

A binding made inside a `<Window>` is window-scoped: it fires only while that window has the focus. A binding made in the app root is app-wide; `scope: "app"` makes that explicit, and `scope: "window"` in the app root is an error (there is no window to scope to). On the desktops a `forFocus` binding fires in the window of the view with the focus, wherever it is made, unless it says `scope: "app"`: a window keeps its focus while another one has the keyboard. A Rust binding lives as long as the component (the owner) that made it; the handler gets the keystroke as written.

Shortcuts work on macOS, Windows, Linux and in browsers (the browser's own keys, such as Ctrl+T or Cmd+W, never reach the page), and on iOS and Android with a hardware keyboard: an iPad's, a Mac's running an iPad app, a tablet's or a Chromebook's, the simulator's and the emulator's. The same code runs everywhere; without a keyboard, no key fires the bindings.

### Actions and the JSON keymap

An **action** is a named command, `namespace::Name` (`editor::Rename`, `menu::SelectNext`). The keymap maps keystrokes to actions, and the code that does the work handles the action, not the key. Users and apps can then change a key without touching that code.

```tsx
import { keymap } from "nsh";

keymap.load([
  { bindings: { "mod+k": "workspace::Search" } },
  { context: "Editor", bindings: { "mod+shift+r": "editor::Rename", "mod+]": ["editor::Indent", { levels: 1 }] } },
]);
keymap.onAction("workspace::Search", () => openSearch());
keymap.onAction("editor::Indent", (e) => indent(e.args.levels));

keymap.bind("mod+p", "workspace::Search");  // rebind
keymap.bind("mod+shift+r", null, { context: "Editor" }); // unbind
keymap.label(keymap.keystrokesFor("workspace::Search")[0]); // show an action's key, e.g. "⌘P"
```

| TS | Rust (`nsh_core::actions`) |
|---|---|
| `keymap.load(table)` | `ActionKeymap::load_json(json)` |
| `keymap.bind(keystroke, action \| null, { context })` | `ActionKeymap::bind(keystroke, Some(Action::new(name)?) / None, context)` |
| `keymap.onAction(name, handler)` | — (handlers on components come with the component migration) |
| `keymap.keystrokesFor(name)` | `ActionKeymap::keystrokes_for(name, &[])` |

- **Defaults per platform.** The keymap starts with the platform's table (macOS, Windows, Linux; iOS follows macOS, Android follows Linux, a browser follows the OS it runs on). Redo, for example, is `cmd+shift+z` on macOS, `ctrl+y` on Windows (which also accepts `ctrl+shift+z`) and `ctrl+shift+z` on Linux. `ActionKeymap::defaults(os, apple_keyboard)` gives it in Rust. [`defaults.matrix`](https://github.com/longbridge/nsh/blob/main/crates/nsh-core/src/actions/defaults.matrix) lists every default action with its keys on the three platforms side by side.
- **Built-in contexts.** The default tables cover every built-in component: `Editor` (and `Editor && completing`), `TextField`, `RichEditor`, `Slider`, `NumberInput`, `TimeField`, `Tabs`, `Select`, `Combobox`, `Listbox`, `Tree`, `DataTable`, `Calendar`, `EmojiPicker`, `Menu`, `MenuBar`, `CommandPalette`, and `Dialog`, `Popover`, `Sheet`, `Tooltip` (Escape is `overlay::Dismiss`, so it can be unbound per context). Each platform keeps its own conventions: macOS uses Command and arrow combinations (`cmd+left` for line start, `ctrl+cmd+e` for rename) and no function keys; Windows and Linux use `home`, `ctrl+home`, `f2` and `f12`.
- **Overrides.** Tables load in order. The same keystroke in the same context, loaded later, rebinds it; `null` unbinds it.
- **Contexts.** A section's `context` is a predicate tested against the key contexts of the focused element and its ancestors, innermost first: a name (`Editor`), `!`, `&&`, `||`, `key == value`, `key != value` and parentheses. The innermost context with a binding of the keystroke decides, even when it unbinds it; bindings without a context belong to the root and come last.
- **Reading keys.** `keymap.keystrokesFor(name)` returns the keystrokes that run the action at the root, in the order they were bound (the defaults, the tables loaded and `bind` calls), written as `ActionEvent.keystroke` writes them (`"cmd+shift+k"`), or an empty array; pass one to `keymap.label` to show it in a menu or hint.
- **Arguments.** An action is its name or `[name, args]`; the handler gets `{ action, args, keystroke }`.

> [!NOTE]
> Elements do not carry key contexts yet, so only root bindings (no `context`) fire at runtime for now. Context bindings already load, override and resolve (`ActionKeymap::resolve`), and the built-in components move to them next.

### keymap.bind

```ts
bind(keystroke: string, handler: (e: { keystroke: string }) => void, options?: KeyBindingOptions): () => void;
```

Runs `handler` when `keystroke` is pressed and returns a function that removes the binding. The handler gets `{ keystroke }`: the keystroke as you wrote it, in its case. Rust: `on_key(keystroke, handler)`, whose handler gets the keystroke itself.

```tsx tabs
import { mount, signal, Text } from "nsh";
import { keymap } from "nsh";
import { Window } from "nsh/desktop";

const open = signal(false);
keymap.bind("mod+k", () => open.set(true), { scope: "app" });
keymap.bind("escape", () => open.set(false), { scope: "app" });

mount(() => <Window id="main"><Text>{open() ? "Search…" : "Press ⌘K"}</Text></Window>);
```

```rust tabs
use nsh_core::prelude::*;

#[component]
pub fn App() -> impl IntoElement {
    let open = signal(false);
    on_key("mod+k", move |_| open.set(true));
    on_key("escape", move |_| open.set(false));
    text(move || if open.get() { "Search…" } else { "Press ⌘K" })
}
```

Pass an object to bind several keystrokes at once; the function returned removes them all. In Rust, each keystroke is one `on_key`:

```tsx tabs
const unbind = keymap.bind({
  "mod+s": save,
  "mod+shift+p": openPalette,
  f5: refresh,
});
```

```rust tabs
on_key("mod+s", move |_| save());
on_key("mod+shift+p", move |_| open_palette());
on_key("f5", move |_| refresh());
```

A binding made while a component renders is removed with the component, so a screen's shortcuts live as long as the screen:

```tsx tabs
function Editor() {
  keymap.bind("mod+enter", send);
  return <Input multiline />;
}
```

```rust tabs
#[component]
fn Editor() -> impl IntoElement {
    on_key("mod+enter", move |_| send());
    input().multiline(true)
}
```

With the dev server, editing a module removes the bindings its top-level code made before it runs again, so hot reload never leaves stale shortcuts behind.

### keymap.label

```ts
label(keystroke: string): string;
```

Returns `keystroke` as menus and hints show it where the app runs: `"⇧⌘L"` on macOS and iOS (and in a browser on a Mac, iPhone or iPad), `"Ctrl+Shift+L"` on Windows, Linux and other browsers, for `"mod+shift+l"`. Rust: `key_label(keystroke)`. Use it to show an app's shortcuts with the keys that work:

```tsx tabs
<Text>Search {keymap.label("mod+k")}</Text>
```

```rust tabs
text(format!("Search {}", key_label("mod+k")))
```

It throws a `TypeError` for an invalid keystroke, as `bind` does; `key_label` and `on_key` panic with the same message.

### Keystrokes

A keystroke is modifiers and a key joined by `+`: `"mod+k"`, `"ctrl+shift+p"`, `"alt+enter"`, `"escape"`, `"f5"`, `"cmd+-"` (Command and minus).

| Modifier | macOS | Windows | Linux |
|---|---|---|---|
| `mod` (also `cmdorctrl`) | Command (⌘) | Ctrl | Ctrl |
| `cmd` (also `command`, `meta`, `super`, `win`) | Command (⌘) | Windows key | Super |
| `ctrl` (also `control`) | Control (⌃) | Ctrl | Ctrl |
| `alt` (also `option`, `opt`) | Option (⌥) | Alt | Alt |
| `shift` | Shift (⇧) | Shift | Shift |

iOS follows macOS (`mod` is Command) and Android follows Windows and Linux (`mod` is Ctrl, `cmd` the Meta key). In a browser, keys follow the platform the browser runs on: `mod` is Command on a Mac, iPhone or iPad and Ctrl elsewhere.

Use `mod` for an app's own shortcuts: it is the key each platform's apps use for them (⌘K on macOS, Ctrl+K on Windows and Linux), so one spelling fits everywhere. The Windows key and Super mostly belong to the system, so `cmd` is rarely right outside macOS.

The key is a letter, digit or punctuation key, written as the character it types on a US keyboard without Shift (`k`, `1`, `,`, `/`, `[`; `"shift+/"` for `?`, `"shift+k"` for Shift+K), or a name: `plus` (the `=` / `+` key, also written `=`), `minus` (also `-`), `space`, `enter` (`return`), `escape` (`esc`), `tab`, `backspace`, `delete` (`del`), `insert`, the arrows `up`, `down`, `left`, `right` (`arrowup`, …), `home`, `end`, `pageup`, `pagedown`, `f1` to `f24`. Case does not matter: `"Mod+Shift+K"` is `"mod+shift+k"`, and a capital letter is the same key, not Shift (`"mod+K"` is `"mod+k"`). Lowercase is the recommended style, which these pages use. `"mod-k"` and `"mod++"` are errors whose messages give the right spelling. Menu shortcuts in `nsh/desktop` take the same keystrokes.

Shortcuts work with any keyboard layout: on a Cyrillic or Greek layout, `mod+k` is the key that types K on a US layout, as menu shortcuts are.

`bind` throws a `TypeError` that says what is wrong with an invalid keystroke (`keymap.bind: invalid keystroke "cmd+kk": unknown key "kk"`), and refuses the keystrokes the system keeps for itself, so an app can never break them:

| Platform | Reserved |
|---|---|
| macOS, iOS | Cmd+Q (quit), Cmd+H (hide), Option+Cmd+H (hide others), Cmd+M (minimize), Ctrl+Cmd+F (full screen) |
| Linux, Windows, Android | Ctrl+Q (quit), Alt+F4 (close), F11 (full screen) |
| Web | None (the browser keeps its own keys) |

### While typing

A text input with the keyboard focus needs its keys: typing, moving the caret, deleting, and select all, cut, copy, paste, undo and redo. So by default a binding does not fire while a text input (or a web view) has the focus if its keystroke is one of these: plain keys and keys with only Shift or Option, the arrows, Home, End, Page Up / Down, Return, Tab, Escape, Backspace, Delete, and `mod+a`, `mod+c`, `mod+v`, `mod+x`, `mod+z`. Other keystrokes with Command or Control, and the function keys, fire wherever the focus is.

`when` changes that (Rust: `KeyOptions { when: When::Always, .. }`):

| `when` | Fires |
|---|---|
| (default) | As above |
| `"always"` | Also in text inputs, before the input sees the key |
| `"notEditing"` | Never while a text input has the focus |

```tsx tabs
// Sends from the message field too.
keymap.bind("mod+enter", send, { when: "always" });
// Only when the user is not typing.
keymap.bind("mod+e", archive, { when: "notEditing" });
```

```rust tabs
use nsh_core::keymap::When;

// Sends from the message field too.
on_key_with("mod+enter", KeyOptions { when: When::Always, ..KeyOptions::default() }, move |_| send());
// Only when the user is not typing.
on_key_with("mod+e", KeyOptions { when: When::NotEditing, ..KeyOptions::default() }, move |_| archive());
```

On iOS and Android, a key an input method is composing with (choosing a candidate, committing) stays the input method's. On the GPUI backend, a native component with the keyboard focus counts as a text input, since it may be a text editor. It sees each key first: a key it handles itself never reaches the bindings, and the bindings that fire while text is edited get the keys it lets through.

### Which binding runs

A key that fires a binding is consumed (a binding with `passThrough` lets it go on, below): it is not typed, the system does not beep, and NSH's own keys do not see it (Escape going back, Tab moving the focus, the arrows scrolling). When several bindings have the same keystroke, the newest one that may fire runs, so a dialog can bind Escape over the screen's binding and the screen's comes back when the dialog's goes. Bindings are checked natively the moment the key is pressed; the handler runs right after, on the engine thread (Rust) or the JS thread (TSX).

Holding a key down fires its binding once, until the key is released; with `repeat: true` it fires again on every auto-repeat (to step through a list, say):

```tsx tabs
keymap.bind("alt+down", nextItem, { repeat: true });
```

```rust tabs
on_key_with("alt+down", KeyOptions { repeat: true, ..KeyOptions::default() }, move |_| next_item());
```

With `passThrough: true` the binding runs and the key goes on as if nothing were bound: Tab still moves the focus, a text input still types. A popup that closes when Tab leaves it binds Tab this way, and the focus moves to the next control:

```tsx tabs
keymap.bind("tab", close, { passThrough: true });
```

```rust tabs
on_key_with("tab", KeyOptions { pass_through: true, ..KeyOptions::default() }, move |_| close());
```

With the keyboard focus on a view that takes presses (`onPress`), a plain Return or Space (Shift allowed) presses that view, and the app's other bindings of those keys give way to it: a dialog's Return for its main action does not act instead of the button the user moved the focus to. A view's own Return or Space binds with `forFocus: true`: bound while the view has the focus, it takes those keys before the press. A tile whose Space flips its switch and whose Return opens it:

```tsx tabs
<View
  onPress={open}
  onFocus={() => (unbind = keymap.bind("space", flip, { forFocus: true }))}
  onBlur={() => unbind?.()}
/>
```

```rust tabs
on_key_with("space", KeyOptions { for_focus: true, ..KeyOptions::default() }, move |_| flip());
```

Single-key shortcuts such as a media player's Space take the key from a control the pointer focused with `overFocused: "pointer"`. On Windows a click focuses the button it lands on, as native buttons do, and except on macOS and iOS a `Select`, `Menu`, `Popover` or `DatePicker` that a click opened gives the focus back to its trigger as it closes. (On macOS and iOS a click leaves the focus where it was, so the option rarely has anything to take.) Without the option, Space presses that control again: after a click on Mute, Space mutes again; after choosing a quality, Space opens the list again. With it, the binding fires instead. A control the keyboard focused (Tab, the arrows) still takes Return and Space, so keyboard users press what they moved to, and text inputs keep their keys as `when` says:

```tsx tabs
keymap.bind("space", togglePlayback, { when: "notEditing", overFocused: "pointer" });
```

```rust tabs
let options = KeyOptions { when: When::NotEditing, over_focused: OverFocused::Pointer, ..KeyOptions::default() };
on_key_with("space", options, move |_| toggle_playback());
```

The keys belong to the newest dialog: when the focus stays on a view a dialog covers (a menu gives it back to its trigger as its item opens a dialog), Return and Space go to the dialog's bindings, and that view's `forFocus` bindings and its press wait until the dialog closes.

A focused component's own bindings come before the app's: while an `Editor` has the focus, its Mod+Enter inserts a line below, whatever the app bound to that key. A binding with `overFocused: true` comes before them instead, so the app takes a key a focused component binds, as a query editor running its text with Mod+Enter does. Bind it while that view has the focus and let it go as the focus leaves, so the component keeps the key elsewhere (Rust: `KeyOptions { over_focused: OverFocused::Always, .. }`). Without the option the order is as before, and a popup's Escape still closes the popup first.

```tsx
const focused = signal(false);
effect(() => {
  if (focused()) keymap.bind("mod+enter", runQuery, { when: "always", overFocused: true });
});

<Editor onFocus={() => focused.set(true)} onBlur={() => focused.set(false)} />
```

Menu shortcuts give way to a binding of the same keystroke: the application menu's ([`nsh/desktop`](./nsh-desktop)) on every desktop, and on macOS the built-in menus' too (Cmd+W, Cmd+C, ...). While you develop with `nsh run`, Cmd+R / Ctrl+R always reloads the app, even if it binds `mod+r`; a packaged app can bind it.

## nativeComponent and nativeModule

`nativeComponent` and `nativeModule` connect your app to what the host app provides, by name, at run time. An iOS or Android app that embeds NSH can register its own views (a map, a chart, a camera preview) by name; `nativeComponent` gives you a typed component for one of them. Because NSH renders with real native views, such a component sits in the view hierarchy like any other view: it is laid out by NSH, clips and scrolls with its parents, and overlaps correctly. An app that embeds NSH from Rust can also register functions, classes and Rust components; `nativeModule` gives you them as one typed object. Your app builds with the stock `nsh build` either way: the host connects what it provides when it runs the app. Rust code places a registered view with `native(name)` from `nsh_core::prelude`, sets its props with `.prop(name, value)` (a JSON value, or a signal or closure of one) or binds one to an animated value with `.bind_prop(name, &value)`, hears its events with `.on_native_event(…)` and calls its commands through an `ElementRef`; TSX imports `nsh`.

```tsx tabs
import { nativeComponent, nativeModule } from "nsh";
```

```rust tabs
use nsh_core::prelude::*; // native, NativeEvent, element_ref
```

See [Native components](../docs/native-components.md) for registering the native side, and [Embedding on iOS](../docs/ios.md) / [Embedding on Android](../docs/android.md).

### nativeComponent

```ts
function nativeComponent<P extends object = {}, E extends object = {}>(
  name: string,
  spec: NativeComponentSpec<P, E>,
): (props: NativeComponentProps<P, E>) => JSX.Element;

interface NativeComponentSpec<P, E> {
  /** Its own props: sent to the component (any JSON value), each when it changes. */
  props: readonly (keyof P & string)[];
  /** The events it emits. */
  events?: readonly (keyof E & string)[];
}
```

Returns a component for the native component the embedding app registered as `name` (Swift `NshAppView.register(component:)`, Java `NshView.registerComponent`). Rust: `native(name)`, a view whose props are JSON values (`.prop("text", json!(…))`) and whose events arrive as `NativeEvent { name, data }`.

- `P` is the type of its own props. Each prop listed in `spec.props` is sent to the native side as JSON when it changes; setting it to `undefined` removes it.
- `E` maps event names to their payloads. An event `regionChange` becomes the handler prop `onRegionChange`.
- The component also takes every [view prop](../elements/view.md) except `children`: `style`, `class`, layout, accessibility, touch handlers and `ref`.

```ts
type NativeComponentProps<P, E> = Omit<ViewProps, "children"> & P & NativeEventHandlers<E>;
type NativeEventHandlers<E> = { [K in keyof E & string as `on${Capitalize<K>}`]?: (data: E[K]) => void };
```

#### Size

The component is laid out like a view, at the size its style gives it. Where the style leaves a dimension open, it uses the size the native component reports (as an image uses its natural size).

#### Commands

Its `ref` receives a `NativeComponentRef`; `ref.command(name, args)` calls command `name` of the native component with `args` (any JSON value). Rust: `ElementRef::command(name, args)`.

```tsx tabs
map.command("zoomTo", { level: 3 });
```

```rust tabs
map.command("zoomTo", json!({ "level": 3 }));
```

#### When nothing is registered

Where nothing is registered under `name` (a different host app, the dev host, the browser), the component renders an empty view and a warning is logged once. Keep the app usable without it, or check for your host before using it.

### Example

The badge here is a native view of the host app, registered as `embed.badge`. NSH lays it out, sends it `text` and `color`, receives its `tap` events, and calls its `pulse` command:

```tsx tabs
import { mount, type NativeComponentRef, signal, View } from "nsh";
import { nativeComponent } from "nsh";
import { Window } from "nsh/desktop";

const Badge = nativeComponent<{ text: string; color?: string }, { tap: { count: number } }>("embed.badge", {
  props: ["text", "color"],
  events: ["tap"],
});

function App() {
  const taps = signal(0);
  let badge: NativeComponentRef | undefined;
  return (
    <View style={{ flex: 1, padding: 20, paddingTop: "calc(env(safe-area-inset-top) + 20px)", gap: 16 }}>
      <Badge
        ref={(node) => (badge = node)}
        text={taps() === 0 ? "Tap the native badge" : `Tapped ${taps()}×`}
        color="#8250df"
        onTap={(e) => {
          taps.set(e.count);
          badge?.command("pulse");
        }}
        style={{ alignSelf: "flex-start", borderRadius: 8, overflow: "hidden" }}
      />
    </View>
  );
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
```

```rust tabs
use nsh_core::prelude::*;
use serde_json::json;

#[component]
pub fn App() -> impl IntoElement {
    let taps = signal(0_u64);
    let badge = element_ref();
    view()
        .flex_1()
        .p_5()
        .gap_4()
        .child(
            native("embed.badge")
                .prop("text", json!("Tap the native badge"))
                .prop("color", json!("#8250df"))
                .element_ref(&badge)
                .on_native_event(move |e: &NativeEvent| {
                    if &*e.name == "tap" {
                        taps.set(e.data["count"].as_u64().unwrap_or(0));
                        badge.command("pulse", json!(null));
                    }
                })
                .self_start()
                .rounded(px(8.0))
                .overflow_hidden(),
        )
        .child(text(move || format!("Tapped {}×", taps.get())))
}
```

### nativeModule

```ts
function nativeModule<T extends object>(specifier: string): T;
```

Returns the exports of the set the embedding app registered as `specifier`: its modules, classes, functions and Rust components, as one object. The app writes the type `T` itself, so nothing about the host is needed when it is built. Rust code built together with the host's crate calls those functions as Rust; `nativeModule` is how TSX reaches them.

```ts
import { nativeModule, signal } from "nsh";

interface TradingApi {
  quote(symbol: string): number;
  placeOrder(symbol: string, quantity: number, side: "Buy" | "Sell"): Promise<Order>;
  on(event: "change", listener: (desk: Desk) => void): () => void;
}

const { Trading } = nativeModule<{ Trading: TradingApi }>("host/trading");

const price = Trading.quote("AAPL");

const desk = signal<Desk | null>(null);
Trading.on("change", (d) => desk.set(d));
```

- Calls work as they do through an import of a set: a plain Rust function returns its value at once, an `async` one returns a promise, and a function you pass is a callback Rust can call later. Rust checks every argument and throws a `TypeError` for a wrong one.
- Each call with the same `specifier` returns the same object.
- Where nothing is registered under `specifier`, `nativeModule` throws a `ReferenceError` naming it. Call it where the app can handle that, or only in the host it is made for.

The host registers the set from Rust, with the platform crate's `set_ui_sets` (next to NSH's own sets) before it starts its views, or `EngineConfig::ui_sets`:

```rust
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;

pub struct Trading;

#[module]
impl Trading {
    /// A sample price.
    pub fn quote(symbol: String) -> Result<f64, String> { /* ... */ }

    /// Calls `listener` with the desk now and after every change
    /// (`change`, the one event), until the returned function is called
    /// or what called `on` goes.
    pub fn on(event: String, listener: Callback<Desk>, cx: CallCx<'_>) -> Result<Stop, String> {
        if event != "change" {
            return Err(format!("no Trading event `{event}`"));
        }
        let listener = Rc::new(RefCell::new(Some(listener)));
        let held = listener.clone();
        cx.start(async move {
            let mut desk = DESK.subscribe(); // a tokio watch channel the host keeps
            loop {
                let Some(listener) = held.borrow().clone() else { return };
                listener.post(desk.borrow_and_update().clone());
                if desk.changed().await.is_err() {
                    return;
                }
            }
        });
        Ok(Stop::new(move || drop(listener.take())))
    }
}

let mut trading = Registry::ui_set("host/trading");
trading.module::<Trading>();
nsh_platform_gpui::set_ui_sets(vec![nsh_base::registry(), trading]);
```

`on` is how the host keeps every app in step with its own data: the task it starts waits for the host's changes and posts each one to the app, so a change made by the host, or by any app through another function, reaches every app that listens. The `Stop` it returns is the function `Trading.on` returns in TSX: it runs once, when the app calls it or when what called `on` goes (a component, or the module's run under hot reload), and here drops the listener, so the task ends.

> [!NOTE]
> Props, events and command arguments cross to the native side as JSON. Registered components and functions are the host app's own code: NSH's [sandbox limits and capabilities](../docs/sandbox-and-capabilities.md) do not apply to what they do.

## MediaSurface

```tsx
import { MediaSurface } from "nsh/rtc";

<MediaSurface trackId={cameraId} fit="cover" mirror style={{ width: 320, height: 180 }} />
```

`MediaSurface` displays a native video track without passing pixels through JS. The default `fit="contain"` shows the whole frame with transparent margins. `"cover"` crops the center to fill the view. `mirror` flips the video horizontally. Children stay above the video and keep their orientation.

The host registers `nsh_gpu::media_renderer` under `nsh_core::gpu::MEDIA_SURFACE`. On macOS a parent can give a `PluginSurface` a `mediaScope` that its Rust `PluginMediaResolver` resolves to a renderer for that instance. An unavailable track or renderer leaves the view transparent.

## gpuView

`gpuView` gives you a component whose box your own Rust code draws with [wgpu](https://wgpu.rs), on every frame it needs one: a drawing of hundreds of thousands of lines, a 3D model, a simulation, at the display's rate. The renderer runs on a render thread, never in JS and never on the main thread, and its frames are shown under the view's children like a background, clipped to its rounded corners, scrolled and overlapped like any view.

```ts
function gpuView<P extends object = {}, E extends object = {}>(
  name: string,
  spec: NativeComponentSpec<P, E>,
): (props: GpuViewProps<P, E>) => JSX.Element;

type GpuViewProps<P, E> = ViewProps & P & NativeEventHandlers<E>;
```

`name` is a renderer your app's Rust crate registers; `spec` lists its props and events as [`nativeComponent`](#nativecomponent)'s does. Each prop is sent to the renderer when it changes, and a prop bound to an animated value moves it on every frame without JS. Children are drawn over the renderer's frame.

In `prepare`, a renderer can borrow the original wgpu adapter and instance with `cx.adapter()` and `cx.instance()`. Use them with `cx.device()` and `cx.queue()` to initialize an external renderer on the same GPU device. Both return `None` if the runtime supplies only a device and queue.

The renderer implements `GpuRenderer` from the `nsh-gpu` crate, which re-exports `wgpu`. It builds its pipelines once in `prepare`, takes its props in `set_prop`, and encodes a frame into `frame.target()` in `render`. A frame is rendered when a prop, the view's size or its scale changed, and on every display frame while `animating()` returns `true`. `frame.emit(name, data)` sends an event: `pick` reaches `onPick`.

On native platforms, a panic in a renderer is logged and stops that renderer alone: its view usually keeps the last frame until it is mounted again, and the other GPU views keep drawing.

```tsx tabs
import { gpuView } from "nsh";

const Spinner = gpuView<{ speed: number }, { pick: { x: number; y: number } }>("app/spinner", {
  props: ["speed"],
  events: ["pick"],
});

<Spinner speed={2} onPick={(e) => console.log(e.x, e.y)} style={{ height: 240, borderRadius: 12 }} />;
```

```rust tabs
use nsh_core::{JsonValue, prelude::*};
use nsh_gpu::{GpuFrame, GpuRegistry, GpuRenderer, wgpu};

#[derive(Default)]
struct Spinner {
    speed: f64,
}

impl GpuRenderer for Spinner {
    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        if name == "speed" {
            self.speed = value.and_then(JsonValue::as_f64).unwrap_or(1.0);
        }
    }

    fn animating(&self) -> bool {
        true
    }

    fn render(&mut self, frame: &mut GpuFrame<'_>) {
        let t = frame.time().as_secs_f64() * self.speed;
        let target = frame.target().clone();
        frame.encoder().begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r: t.sin() * 0.5 + 0.5, g: 0.3, b: 0.6, a: 1.0 }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
    }
}

#[native_module("app/scenes")]
fn scenes(registry: &mut Registry) {
    registry.gpu_renderer("app/spinner", Spinner::default);
}
```

Rust UI places one with `gpu_view().renderer(Spinner::default)` (or `.renderer_named("app/spinner")`), sets props with `.prop(name, value)`, binds them with `.bind_animated_prop(name, &value)` and hears events with `.on_native_event(…)`.

The frame is `frame.width()` × `frame.height()` pixels of `frame.format()`, 8-bit RGBA or BGRA: clear it first, and write sRGB-encoded colors with premultiplied alpha, as CSS colors. The device is shared by the views of a window: a high-performance GPU, with all of its features and limits. A window left without GPU views gives the device's memory back after a while, and the next view gets a new device in `prepare`: create GPU resources there rather than keeping them from an earlier renderer. Where no GPU is available, or nothing is registered under `name`, the view draws only its own style and children. GPU views draw on Windows, Linux, macOS, iOS and Android today; the other platforms show their style and children while their support lands.

## Accessibility

The accessibility API reads the user's accessibility settings (is a screen reader running, did they ask for less motion) and talks to the screen reader. Rust code calls `screen_reader()`, `reduce_motion()` and `announce_for_accessibility()` from `nsh_core::prelude` and moves the focus with an `ElementRef`; TSX imports `screenReaderEnabled()`, `reduceMotion()`, `announce()` and `setAccessibilityFocus()` from `nsh`. The settings are reactive: read them in a binding, `computed` or `effect`, and what reads them updates when the user changes them. The accessibility props of elements (`accessibilityLabel`, `role`, ...) are documented under [Elements](../elements/index.md); the guide is [Accessibility](../docs/accessibility.md).

```tsx tabs
import { announce, reduceMotion, screenReaderEnabled, setAccessibilityFocus } from "nsh";
```

```rust tabs
use nsh_core::prelude::*; // screen_reader, reduce_motion, announce_for_accessibility, element_ref
```

### screenReaderEnabled

```ts
const screenReaderEnabled: Accessor<boolean>;
```

Whether a screen reader (VoiceOver, TalkBack) is running. Reactive: what reads it updates when the user turns the screen reader on or off. Rust: `screen_reader() -> bool`, reactive in the same way.

On Windows it follows the system's screen reader flag (`SPI_GETSCREENREADER`), which Narrator, NVDA and JAWS set. An assistive tool that only reads UI Automation without setting that flag is not counted: whether any UI Automation client listens is not a sign of a screen reader, since input methods, the touch keyboard and automation tools listen too.

```tsx tabs
<If when={!screenReaderEnabled()} else={<Text onPress={next}>Next photo</Text>}>
  <Text>Swipe for the next photo</Text>
</If>
```

```rust tabs
when(move || !screen_reader(), || text("Swipe for the next photo"))
    .otherwise(move || text("Next photo").on_press(next))
```

### reduceMotion

```ts
const reduceMotion: Accessor<boolean>;
```

Whether the user asked for less motion (Reduce Motion on iOS, Remove animations on Android). Reactive. Rust: `reduce_motion() -> bool`. Tailwind classes follow it too with the `motion-reduce:` variant.

```tsx tabs
const open = () => {
  if (reduceMotion()) panel.set(0);
  else panel.spring(0);
};
```

```rust tabs
let open = move || {
    if reduce_motion() {
        panel.set(0.0);
    } else {
        let _ = panel.spring(0.0, Spring::default());
    }
};
```

### announce

```ts
function announce(message: string): void;
```

The screen reader reads `message` (a VoiceOver announcement, TalkBack). Use it for results that appear without focus moving, such as "Saved". Rust: `announce_for_accessibility(message)`.

### setAccessibilityFocus

```ts
function setAccessibilityFocus(node: ViewRef): void;
```

Moves the screen reader's focus to `node` (an element's `ref`). Rust: `ElementRef::set_accessibility_focus()`.

```tsx tabs
import { effect, Text, View, type ViewRef } from "nsh";
import { announce, screenReaderEnabled, setAccessibilityFocus } from "nsh";

function Saved() {
  let note!: ViewRef;
  const save = () => {
    announce("Saved");
    setAccessibilityFocus(note);
  };
  // Runs again when the setting changes, until the component goes.
  effect(() => console.log("screen reader", screenReaderEnabled()));
  return (
    <View style={{ gap: 8 }}>
      <Text onPress={save} role="button">Save</Text>
      <Text ref={note}>Your changes are kept on this device.</Text>
    </View>
  );
}
```

```rust tabs
use nsh_core::prelude::*;

#[component]
fn Saved() -> impl IntoElement {
    let note = element_ref();
    let save = move || {
        announce_for_accessibility("Saved");
        note.set_accessibility_focus();
    };
    // Runs again when the setting changes, until the component goes.
    effect(|| log::info!("screen reader {}", screen_reader()));
    view()
        .gap_2()
        .child(text("Save").role(AccessibilityRole::Button).on_press(save))
        .child(text("Your changes are kept on this device.").element_ref(&note))
}
```

## Types

`nsh` also exports the types of the reactive API and of the host elements. The most used ones:

| Type | What it is |
|---|---|
| `Accessor<T>` | A readable value: `() => T` |
| `Signal<T>` | An `Accessor<T>` with `set` and `update` |
| `SignalOptions<T>` | Options of `signal` and `computed` (`equals`) |
| `Context<T>` | What `context` returns |
| `Component<P>` | `(props: P) => JSX.Element` |
| `JSX` | The JSX namespace (`JSX.Element`) |
| `ViewRef`, `InputRef`, `ScrollRef`, `ListRef`, `WebViewRef`, `VideoRef`, `NativeComponentRef` | What a `ref` receives, each element's own type (`ViewRef` and the types over it): focus, scroll and other commands. `ViewRef` is also what an element is (`JSX.Element`). See [ref methods](../elements/index.md#ref-methods) |
| `ViewProps`, `TextProps`, `ImageProps`, `ScrollProps`, `CommonProps`, `TouchProps` | Props of host elements |
| `ViewStyle`, `TextStyle`, `InputStyle`, `ImageStyle`, `LayoutStyle`, `StyleProp<T>` | Style objects; see the [style reference](./style-reference.md) |
| `ColorValue`, `DimensionValue`, `LengthValue`, `TransformStep` | Values inside styles |
| `GestureResponderEvent`, `MouseEvent`, `MouseButton`, `AuxClickEvent`, `ContextMenuEvent`, `PressEvent`, `ScrollEvent`, `PanEvent`, `TouchPoint` | Event payloads |
| `Point`, `Size`, `Bounds`, `Edges`, `Modifiers` | The shapes payloads and props are made of, with GPUI's fields (`nsh_core::geometry`) |
| `PixelSize` | An image's or a video's own size in pixels (`onLoad`, `Image.getSize`, the clipboard's and the picker's images), where `Size` is points |
| `ImageAsset` | What importing an image file gives (`{ url, size: Size, scales? }`; `scales` lists its [pixel-density variants](../docs/images-and-assets.md#pixel-densities)) |
| `OS` | `"ios" \| "android" \| "macos" \| "windows" \| "linux" \| "web"` |
| `AccessibilityRole`, `AccessibilityState` | Accessibility props |

```tsx
import { type GestureResponderEvent, type InputRef, signal } from "nsh";

let field: InputRef | undefined;
const onPress = (e: GestureResponderEvent) => field?.focus();
```

`StyleProp<T>` accepts one style or a list merged left to right, skipping falsy entries:

```tsx
<View style={[styles.card, selected() && styles.selected]} />
```
