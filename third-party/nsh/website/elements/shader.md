---
title: Shader
description: "The Shader element: a view whose box a GPU program written in WGSL draws, under its children."
order: 70
group: primitives
demo: el-shader
---

# Shader

A shader is a view whose box a GPU program draws: gradients that flow, noise and grain, plasma, aurora, holographic
foil, ripples that follow a tap. You write one WGSL function, `shade`, that gives the color of each point of the box;
the platform runs it on the GPU at the screen's resolution, over the view's background and under its children.
Animated values move it natively, frame by frame, with no work in the app's code. TSX makes one with `<Shader>` from
`nsh`, Rust with `shader().source(program)`.

```tsx tabs
import { mount, Shader } from "nsh";
import { Window } from "nsh/desktop";

const GLOW = /* wgsl */ `
struct Uniforms { tint: vec4f }

fn shade(uv: vec2f) -> vec4f {
  let d = distance(uv, vec2f(0.5));
  let pulse = 0.5 + 0.5 * sin(nsh.time * 2.0);
  let glow = smoothstep(0.5, 0.0, d) * (0.6 + 0.4 * pulse);
  return vec4f(uniforms.tint.rgb * glow, 1.0);
}`;

function Glow() {
  return <Shader source={GLOW} uniforms={{ tint: "#38bdf8" }} style={{ height: 200, borderRadius: 14 }} />;
}

mount(() => (
  <Window id="main">
    <Glow />
  </Window>
));
```

```rust tabs
use nsh_core::{prelude::*, shader::Shader};

const GLOW: &str = r#"
struct Uniforms { tint: vec4f }

fn shade(uv: vec2f) -> vec4f {
  let d = distance(uv, vec2f(0.5));
  let pulse = 0.5 + 0.5 * sin(nsh.time * 2.0);
  let glow = smoothstep(0.5, 0.0, d) * (0.6 + 0.4 * pulse);
  return vec4f(uniforms.tint.rgb * glow, 1.0);
}
"#;

fn glow() -> impl IntoElement {
    let program = Shader::compile(GLOW).expect("a valid shader");
    shader()
        .source(program)
        .uniform("tint", Hsla::from(rgb(0x38bdf8)))
        .h(px(200.0))
        .rounded(px(14.0))
}
```

## The shader

A shader's source is WGSL, the shading language of WebGPU. It defines one function:

```wgsl
fn shade(uv: vec2f) -> vec4f
```

- `uv` is the point of the view's box, from `(0, 0)` at its top left corner to `(1, 1)` at its bottom right, y
  growing downwards as in CSS.
- The result is the point's color: red, green, blue and alpha in 0..1, in sRGB with straight alpha, as CSS colors
  are. Values outside 0..1 are clamped.

Next to `shade` the source holds whatever helper functions, constants and `var<private>` variables it needs. NSH
supplies the entry points and reads the shader's inputs from two places.

### Built-ins

| Built-in | Type | Value |
|---|---|---|
| `nsh.size` | `vec2f` | The view's size in points. |
| `nsh.time` | `f32` | Seconds since the shader appeared. A shader that reads it draws every display frame by default while visible. |
| `nsh.scale` | `f32` | Pixels per point of the frame being drawn. |

`uv * nsh.size` is the point in points; `nsh.size.x / nsh.size.y` is the aspect ratio, which keeps circles round in
a box that is not square.

### Uniforms

Values the app sets go in a struct named `Uniforms`, which the shader reads as `uniforms`:

```wgsl
struct Uniforms {
  colors: array<vec4f, 4>,
  speed: f32,
  center: vec2f,
}

fn shade(uv: vec2f) -> vec4f {
  let t = nsh.time * uniforms.speed;
  // …
}
```

The `uniforms` prop sets its members by name. Each type takes these values:

| WGSL type | Values |
|---|---|
| `f32`, `i32`, `u32` | A number (rounded toward zero for `i32` and `u32`), or an animated value |
| `vec2f` | `[x, y]`: two numbers or animated values |
| `vec3f` | A color (its red, green and blue), an animated color, or three numbers |
| `vec4f` | A color with its alpha, an animated color, or four numbers |
| `array<vec4f, N>` | A list of up to `N` colors (or of four numbers each): a palette, the stops of a gradient |

Colors are any CSS color (`"#38bdf8"`, `"rgb(56 189 248)"`, `"hsl(199 93% 60%)"`) and reach the shader as sRGB
components in 0..1. Members the app leaves out are zero. Setting `uniforms` again draws the shader again with the new
values.

```tsx
const palettes = { Sunset: ["#ff6b6b", "#ffb86b", "#7b5cff", "#ff4fa3"], Lagoon: ["#00c2a8", "#2f80ed", "#a0f0ff", "#0b3d91"] };
const palette = signal<keyof typeof palettes>("Sunset");

<Shader source={MESH} uniforms={{ colors: palettes[palette()], speed: 0.5 }} style={{ height: 200 }} />;
```

## Animated uniforms

A uniform may be a [native animated value](../modules/nsh.md#animation), or a node derived from one
(`interpolate`, arithmetic). The platform writes its value into the shader on every frame it changes and draws again,
on the UI thread: the animation runs at full frame rate however busy the app's code is. Numbers animate `f32`, `i32`
and `u32` members and the components of a `vec2f`; an interpolation to colors animates a `vec3f` or `vec4f`.

```tsx tabs
import { Animated, cleanup, createAnimatedValue, Easing, Shader } from "nsh";

const RIPPLE = /* wgsl */ `
struct Uniforms { center: vec2f, wave: f32, tint: vec4f }
fn shade(uv: vec2f) -> vec4f {
  let d = distance(uv * nsh.size, uniforms.center * nsh.size) / max(nsh.size.x, nsh.size.y);
  let ring = exp(-pow((d - uniforms.wave * 0.75) * 28.0, 2.0)) * (1.0 - uniforms.wave);
  return vec4f(vec3f(0.03, 0.03, 0.06) + uniforms.tint.rgb * ring * 1.6, 1.0);
}`;

function Ripple() {
  const wave = createAnimatedValue(0);
  const tint = wave.interpolate({ inputRange: [0, 1], outputRange: ["#38bdf8", "#c084fc"] });
  const loop = Animated.loop(Animated.timing(wave, { toValue: 1, duration: 2200, easing: Easing.out(Easing.quad) }));
  loop.start();
  cleanup(() => loop.stop());
  return <Shader source={RIPPLE} uniforms={{ center: [0.5, 0.5], wave, tint }} style={{ height: 200, borderRadius: 14 }} />;
}
```

```rust tabs
use nsh_core::{prelude::*, shader::Shader};

fn ripple(program: Shader) -> impl IntoElement {
    let wave = animated_value(0.0);
    wave.timing(1.0, 2200.0, Easing::Linear);
    shader()
        .source(program)
        .uniform("wave", &wave)
        .uniform("center", [0.5_f32, 0.5])
        .h(px(200.0))
}
```

## Pausing

`paused` stops the shader's clock: `nsh.time` keeps its value and the shader holds its picture. Setting it back to
`false` starts the clock from where it stopped. Uniforms and size changes still draw a paused shader.

```tsx
const paused = signal(false);

<Shader source={AURORA} paused={paused()} style={{ height: 200 }} onPress={() => paused.set(!paused())} />;
```

A shader that does not read `nsh.time` draws when its size or its uniforms change, and holds its picture in between.

## Frame rate

`frameRate` caps how often a time-driven shader redraws, in frames per second.
For a slow-moving background, set `frameRate={30}` to limit redraws driven by `nsh.time` to 30 per second.
The clock still measures elapsed time, so the animation keeps its speed. A change to the size, an input picture
or a uniform requests a frame immediately. This includes animated uniforms.

```tsx
<Shader source={GLOW} frameRate={30} uniforms={{ tint: "#38bdf8" }} style={{ height: 200 }} />
```

Only `Shader` takes this prop. Omit it or set it to zero to follow the display's refresh rate.

## Render scale

`renderScale` renders the shader's frames at a fraction of the screen's pixels and stretches them over the box with
linear filtering. A soft, full-screen background (a gradient, clouds, an aurora) looks the same at half the pixels and
costs the GPU about a quarter of the work. `nsh.size` stays the box in points and `nsh.scale` reports the pixels per
point it renders at, so the shader needs no change.

```tsx
<Shader source={CLOUDS} renderScale={0.5} style={{ flex: 1 }}>
  <Text style={{ fontSize: 48 }}>21°</Text>
</Shader>
```

Only the shader's own frames get fewer pixels: layout, presses and the children (which draw at full resolution over
it) are as they are, and the rounded corners clip it sharply. Keep it at 1 for fine detail such as thin lines or text
drawn by the shader.

## Children and clipping

A shader is a container: it takes every prop of a [view](./view.md) (styles, padding and layout of its children,
press and gesture props, `onLayout`, accessibility, `ref`), and its children draw over the shader. The shader fills
the view's box the way a background does, inside its rounded corners (`borderRadius`), over its `backgroundColor`.

```tsx
<Shader source={HOLO} uniforms={{ tilt }} style={{ height: 200, borderRadius: 18, padding: 20, justifyContent: "space-between" }}>
  <Text style={{ color: "#ffffff", fontSize: 13, fontWeight: "600" }}>NATIVE SHELL</Text>
  <Text style={{ color: "#ffffff", fontSize: 26, fontWeight: "700" }}>4242 0000 1717</Text>
</Shader>
```

Give the shader a size through its styles (width / height, `flex`, an aspect ratio) or let its children size it.

## Effects, transitions and the screen

A shader can also draw what other views draw. Its WGSL then reads pictures through four functions, each taking a
point `uv` of its box and returning a straight sRGB color with alpha, transparent outside the picture:

| Function | Reads |
|---|---|
| `sample_content(uv)` | an effect's children, or the whole surface for a screen effect |
| `sample_backdrop(uv)` | what is behind the view (any shader may read it) |
| `sample_from(uv)` | a transition's side it leaves |
| `sample_to(uv)` | a transition's side it comes to |

`nsh.progress` is an effect's `progress` or how far a transition is (0 to 1), and `nsh.overflow` how far beyond the
box the shader draws, in points.

Several glass views near each other (a tab bar of buttons, a row of cards) share one picture of what is behind them on
macOS, iOS and the web.

**`ShaderEffect`** draws its children through the shader: they keep their presses, focus and accessibility, and what
shows is the shader's result. `progress` is a number or an animated value, which moves the effect natively.
`maxSampleOffset` lets the shader draw that many points beyond the box (a glow, a blur's edge); its `uv` then goes
below 0 and above 1. Without `source` the children draw as they are.

```tsx
import { createAnimatedValue, ShaderEffect, Text } from "nsh";

const WIPE_OUT = `
fn shade(uv: vec2f) -> vec4f {
  let c = sample_content(uv);
  let edge = smoothstep(nsh.progress - 0.05, nsh.progress + 0.05, uv.x);
  return vec4f(c.rgb, c.a * edge);
}`;

const gone = createAnimatedValue(0);

<ShaderEffect source={WIPE_OUT} progress={gone} style={{ padding: 16 }}>
  <Text>Wiped away as `gone` goes to 1</Text>
</ShaderEffect>
```

**`ShaderTransition`** changes its children through the shader when `value` (a string, number or boolean) changes,
not for its first value: `sample_from` is a picture of what they drew before, `sample_to` what they draw now, and
`nsh.progress` goes from 0 to 1 over `duration` milliseconds (300). Without `source` it runs `fallback`: `"fade"` (a
cross-fade, the default) or `"none"`.

```tsx
<ShaderTransition source={WIPE} value={card()} duration={450}>
  <Card name={card()} />
</ShaderTransition>
```

**`ScreenEffect`** and **`ScreenTransition`** do the same for the whole surface (its pages, dialogs and overlays). They
take no space and have no children; put them anywhere in the app. The last screen effect mounted with a `source`
draws.

Pages and dialogs come and go through a shader with **`transitionShader`**: `{ source, uniforms, duration }` on a
`NavPage` or a `Dialog` (Rust: `.transition_shader(TransitionShader::new(program))` on `nav_page()` or `dialog()`).
When the page is pushed or popped, or the dialog shown or closed, the lower side (the page under it, the app without
the dialog) is `sample_from` and the upper `sample_to`; `nsh.progress` goes from 0 to 1 as the page or the dialog
comes and from 1 to 0 as it goes, so one shader draws both ways. On the web, write the key `transitionShader` out in
the app's code: a web package has shaders only when the app's code names them, so a change whose key comes only from
data (`{...props}`) does not run through its shader; the page's or the dialog's `animation` runs instead. The package
of an app with a Rust root loads its shaders when the app first uses one, so the first such change there usually runs
its `animation` too.

```tsx tabs
<NavPage title="Details" transitionShader={{ source: RIPPLE, duration: 500 }}>…</NavPage>
```

```rust tabs
use std::time::Duration;

use nsh_base::nav_page;
use nsh_core::{prelude::*, shader::{Shader, TransitionShader}};

fn details() -> impl IntoElement {
    let ripple = Shader::compile(RIPPLE).expect("a valid shader");
    nav_page()
        .title("Details")
        .transition_shader(TransitionShader::new(ripple).duration(Duration::from_millis(500)))
        .child(text("…"))
}
```

The shader takes the place of the page's or the dialog's `animation`, whatever it is (`"none"` too). The `animation`
runs on a device without a GPU, when the user asks for less motion (Reduce Motion, Remove animations), and for a
source that does not compile; with `"none"`, and on desktop for a page without an `animation`, the change then shows
at once. A push, pop, show or close that starts while one runs completes that one first: its page or dialog arrives or
leaves, its `onShow` or `onDismiss` fires, and the new change starts from there.

The platforms take the pictures when what they show changes, at most once per display frame. A picture is drawn by
the platform's own renderer, so what it cannot draw into a picture (a video, a web page, another app's view) shows
transparent in it.

## Props

A shader takes the props of a [view](./view.md) plus:

| Prop | Rust | Type | Description |
|---|---|---|---|
| `source` | `.source(program)` | `string` | The WGSL source defining `fn shade(uv: vec2f) -> vec4f`. Rust compiles it with `Shader::compile(source)`. |
| `uniforms` | `.uniform(name, value)` | `Record<string, ShaderUniform>` | The values of the members of `struct Uniforms`, by name: numbers, colors, animated values and lists of them. |
| `paused` | `.paused(bool)` | `boolean` | Stops the clock of `nsh.time`. Default `false`. |
| `frameRate` | `.frame_rate(hz)` | `number` | Limits redraws driven only by `nsh.time` (`Shader` only). A positive finite value sets a limit in Hz. Other values restore the default display rate. |
| `renderScale` | `.render_scale(n)` | `number` | The fraction of the screen's pixels per point its frames are rendered at, above 0 and at most 1, stretched over the box (`Shader` only). Default 1. |

`ShaderEffect` and `ScreenEffect` take `source` (optional), `uniforms` and `paused` plus:

| Prop | Rust | Type | Description |
|---|---|---|---|
| `progress` | `.progress(n)`, `.animated_progress(&value)` | `number \| AnimatedNode` | `nsh.progress`. Default 0. |
| `maxSampleOffset` | `.max_sample_offset(px(n))` | `number` | How far beyond the box, in points, the shader draws and its pictures reach (`ShaderEffect` and `ShaderTransition`). Default 0. |

`ShaderTransition` and `ScreenTransition` take `source`, `uniforms` and `paused` plus:

| Prop | Rust | Type | Description |
|---|---|---|---|
| `value` | `.value(key)` | `string \| number \| boolean` | When it changes, the transition runs (not for the first value). |
| `duration` | `.duration(Duration)` | `number` | How long it runs, in milliseconds. Default 300. |
| `fallback` | `.fallback(TransitionFallback)` | `"fade" \| "none"` | What runs without a `source`. Default `"fade"`. |

`NavPage` and `Dialog` take:

| Prop | Rust | Type | Description |
|---|---|---|---|
| `transitionShader` | `.transition_shader(TransitionShader::new(program))`, `.uniform(name, value)`, `.duration(Duration)` | `{ source: string; uniforms?: Record<string, ShaderUniform>; duration?: number }` | The shader the page or dialog comes and goes through in place of its `animation`. `duration` in milliseconds, 350 by default. |

## Errors

Run [`nsh check`](../docs/cli.md#nsh-check) to catch WGSL compilation errors before launching the app. It checks the
`source` of `Shader`, `ShaderEffect`, `ShaderTransition`, `ScreenEffect` and `ScreenTransition` imported from `nsh`.
It reads literal strings, `const` strings in the same file, and strings built from them by concatenation or template
interpolation.

NSH checks every shader when its source is set, before it reaches the GPU. A shader that does not compile logs a
warning with the line and column in its source and what is wrong, for example:

```text
the shader of node 12: 2:1: `shade` takes the point's `uv: vec2f` and returns its color, a `vec4f`
```

The view then shows its background and children. A uniform the struct lacks, or a value its type does not take,
logs a warning naming the uniform, and the other uniforms apply.

Each source compiles once: views that share a source, and a source set again, use the compiled shader.

A valid shader can still be refused by the device when it builds its pipeline. On `<Shader>`,
`onError={({ message }) => …}` (Rust: `.on_error(|e: &ShaderErrorEvent| …)`) reports that refusal once for
the current source, so the app can replace just that view with a canvas or image. The event's `message` is
`"Shader pipeline refused"`, without driver diagnostics. Changing uniforms does not repeat it, and a
late refusal for a replaced source is ignored. A view kept off the tree hears its refusal when it returns
with the same source. Waiting for the first frame, a source validation error
and a device without shader support do not raise this event. It does not change `shadersAvailable()`.

The first time a source is used, building its pipeline can take a moment (seconds on some Windows drivers), and
the view shows its background and children until then. `onReady={() => …}` on `<Shader>` and `<ShaderEffect>`
(Rust: `.on_ready(|_| …)`) fires once when the first frame for the current source is drawn, so the app can keep a
placeholder up, or start a timed animation, until the shader is actually on screen. The frame shows within a
display frame or two. Changing uniforms does not repeat it; a new source fires it again. It never fires for a
source the device refused (`onError`), for a view whose box is empty, or on a device without shader support. It is
not repeated for a listener added later or for a view that was off the tree when the frame was drawn.

## Rules and limits

- `shade` has exactly the signature `fn shade(uv: vec2f) -> vec4f`. The source declares its own functions,
  constants, structs and `var<private>` variables; NSH supplies the entry points and the bindings.
- The source is at most 64 KiB.
- `struct Uniforms` takes at most 4096 bytes, with members of the types in the table above.
- A frame is at most 4096 pixels a side: a larger view draws its shader at a lower scale, as `renderScale` does.

For noise, hash the integer cell a point is in (`bitcast<vec2u>(vec2i(floor(p)))` mixed with multiplies and
xor-shifts) rather than `fract(sin(…) * 43758.5)`: integer hashes give the same value for a cell everywhere it is
computed, so value noise stays seamless on every GPU. The gallery's shaders show one.

## Platforms

On iOS, Android, macOS, Windows and Linux, and in GPUI apps, NSH renders shaders on the GPU with wgpu (Metal on Apple
platforms, Vulkan, Direct3D 12 or OpenGL elsewhere) at the screen's scale, and shows each frame under the view's
children. Rendering runs alongside the UI: a frame appears one or two display frames after it is drawn, and the UI
stays responsive while the GPU works. On the web, NSH translates the shader to GLSL and draws it with WebGL 2.

On Windows, the first shader opens the GPU device in the background. Until it is ready, a shader view shows its
background and children, and a page or dialog uses its regular transition rather than waiting for its shader.

Shaders draw at most once per display frame, and only when what they show changes: a shader with fixed uniforms draws
once, one that reads `nsh.time` at its [frame rate](#frame-rate), and one with animated uniforms while they move.

### Whether shaders draw

`shadersAvailable()` from `nsh` (Rust `shaders_available()`) tells whether the platform draws shaders, and is
reactive. It is `true` on the platforms above and in headless tests, and `false` in a terminal and in apps built with
the `shader` feature turned off. It starts `true` and turns `false` for good when the first shader mounts on a machine
whose GPU NSH cannot open (a browser without WebGL 2). An app that wants a picture either way shows its shader while it
holds and its own drawing, a canvas or an image, otherwise:

```tsx tabs
function Backdrop() {
  return (
    <If when={shadersAvailable()} else={<Canvas draw={drawBackdrop} style={{ flex: 1 }} />}>
      <Shader source={BACKDROP} style={{ flex: 1 }} />
    </If>
  );
}
```

```rust tabs
fn backdrop(program: Shader) -> impl IntoElement {
    when(shaders_available, move || shader().source(program.clone()).size_full())
        .otherwise(|| canvas(paint_backdrop).size_full())
}
```

Whether a source compiles is a separate answer: `Shader::compile` returns its errors (see [Errors](#errors)).

## Rust

`shader()` (from `nsh_core::element`) makes a shader view; `.source(program)` gives it a compiled `Shader`
(`nsh_core::shader::Shader::compile(source)`, which returns the same errors as above). Compile a program once and
share it: it is cheap to clone. The program may be bound, `.source(move || …)`, to switch programs.

| Method | Description |
|---|---|
| `.uniform(name, value)` | Sets a member of `struct Uniforms`: a number, a `Color` or `Hsla`, `[f32; 2]` / `[f32; 3]` / `[f32; 4]`, or a `Vec<UniformValue>`. A bound value (`move \|\| …`) sets it again when it changes; an animated value (`&wave`: a number, or colors for a `vec3f` / `vec4f`) moves it on every frame, natively. |
| `.paused(bool)` | Stops the clock of `nsh.time`; bindable. |
| `.frame_rate(hz)` | Caps time-driven draws of a fill. Accepts an `f32` or a binding. |

Children are added with `.child(..)`, styles with the usual typed methods. `shader_effect()`, `shader_transition()`,
`screen_effect()` and `screen_transition()` make the other elements, with the methods in the tables above.
