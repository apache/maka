---
title: Styling
description: Typed style methods in Rust and the style prop in TSX - flexbox, grid and CSS effects - colors, borders, corners, shadows, gradients, filters, transforms and transitions, with platform differences.
order: 30
group: ui
demo: guide-styling
---

# Styling

Every element is styled with the same native styles, written two ways. In Rust, styles are typed methods chained on the element (`.p_4()`, `.rounded(px(12.0))`, `.bg(color)`); in TSX, a `style` prop of camelCase properties, or [Tailwind classes](./tailwind.md). Both include CSS features such as box shadows, gradients, filters, outlines, transitions and grid, and only the properties that changed are sent to the native view.

The three ways write one set of properties and mean the same. Their names are CSS's (a few take the plainer names apps write, such as `paddingHorizontal`, `marginStart` and `numberOfLines`), and CSS values (colors, gradients, filters, shadows, transforms, alignment keywords) and Tailwind utilities mean what they mean on the web, each Rust method and utility setting what Tailwind CSS 4 generates for it, so what you know from the web carries over: `paddingLeft` is `padding-left` and `pl-4`, `boxShadow` is `box-shadow`, `display: "flex"` is a row as the `flex` class is. The rest is made for native apps: lengths are points (`16`, `"50%"`, `"auto"`; classes take `rem` and CSS's other units), the defaults are native layout's (listed below), a value that changes takes numbers instead of a string (`translate: [x, 0]`, a shadow's layers), and what the platforms do beyond CSS has [extensions](#extensions) of its own.

```tsx tabs
<View
  style={{
    padding: 16,
    borderRadius: 12,
    backgroundColor: "#ffffff",
    borderWidth: 1,
    borderColor: "#d0d7de",
    boxShadow: "0 4px 12px rgba(0, 0, 0, 0.12)",
  }}
>
  <Text style={{ fontSize: 17, fontWeight: "600", color: "#1f2328" }}>Card</Text>
</View>
```

```rust tabs
view()
    .p_4()
    .rounded(px(12.0))
    .bg(white())
    .border_1()
    .border_color(rgb(0xd0d7de))
    .shadow([BoxShadow {
        offset_y: px(4.0),
        blur: px(12.0),
        color: rgba(0x0000001f).into(),
        ..BoxShadow::default()
    }])
    .child(
        text("Card")
            .text_size(px(17.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(0x1f2328)),
    )
```

This page covers how styles combine and the visual properties. Layout properties (flexbox, grid, sizes, positions) are on [Layout](./layout.md), text properties on [Text](./text.md), and every property with its type is listed in the [style reference](../modules/style-reference.md).

## Combining styles

In Rust, shared styles are functions that take an element and return it styled, and conditions are plain Rust: `.when(condition, |v| ..)` for what is known when the element is made, `.style_when(signal, |s| ..)` for styles that switch while the app runs. In TSX, `style` takes an object, or an array of objects merged left to right; falsy entries (`false`, `null`, `undefined`) are skipped, which makes conditional styles short:

```tsx tabs
const styles = {
  button: { paddingHorizontal: 16, paddingVertical: 10, borderRadius: 10, backgroundColor: "#0969da" },
  disabled: { opacity: 0.4 },
  danger: { backgroundColor: "#cf222e" },
} as const;

<View style={[styles.button, props.danger && styles.danger, busy() && styles.disabled]} />
```

```rust tabs
fn button(danger: bool, busy: Signal<bool>) -> View {
    view()
        .px_4()
        .py(px(10.0))
        .rounded(px(10.0))
        .bg(rgb(0x0969da))
        .when(danger, |v| v.bg(rgb(0xcf222e)))
        .style_when(busy, |s| s.opacity(0.4))
}
```

In TSX, define shared styles as constants outside components (with `as const`, so TypeScript keeps literal types such as `"row"`). A plain object is all it takes: styles are parsed in Rust each time they are set, from objects nobody needs to register.

A style that reads signals follows them: in Rust, give the method a closure (`.bg(move || ..)`), and only that property is set again when the signals change; in TSX, a style expression that reads signals is rebuilt, and NSH sends only the properties whose values differ:

```tsx tabs
<View style={{ backgroundColor: selected() ? "#ddf4ff" : "#ffffff", padding: 12 }} />
```

```rust tabs
view()
    .p_3()
    .bg(move || if selected.get() { rgb(0xddf4ff) } else { rgb(0xffffff) })
```

When a TSX element has both, `style` wins over `class`: classes are applied first, then the inline style on top. A key set to `undefined` sets nothing (`backgroundColor: active ? accent : undefined` keeps the class color when inactive); `null` sets the default. In Rust, a later method wins over an earlier one for the same property.

Within one style (an object, or an array merged into one), the order of the keys makes no difference: a more specific property wins over its shorthand, `borderTopWidth` over `borderWidth`, `borderLeftColor` over `borderColor`, `marginTop` over `marginVertical` over `margin` (padding alike), `rowGap` over `gap`, `flexGrow` over `flex`, `gridColumnStart` over `gridColumn`. A specific property set to `null` there shows the shorthand's value.

## Units and values

- **Lengths are points** (density-independent pixels): `px(100.0)` in Rust and `width: 100` in TSX are 100pt, which is 200 or 300 physical pixels on a 2× or 3× screen.
- **Percentages** (`relative(0.5)` in Rust, `"50%"` in TSX) are relative to the parent, for sizes, positions, margins and paddings ([Layout](./layout.md)).
- **Angles** are `deg(45.0)`, `radians(0.5)` or `turn(0.25)` in Rust, and degrees as numbers or strings with a unit in TSX: `45`, `"45deg"`, `"0.5rad"`; CSS's `rotate` and `transform` also take `"0.25turn"`, and inside a `transform` string every angle has its unit.
- **Durations** are milliseconds: `.duration(150.0)` in Rust, numbers or strings (`"150ms"`, `"0.2s"`) in TSX.

## Defaults

Where nothing sets a property, NSH's defaults apply:

| | Default |
|---|---|
| Layout of a view's children | a column (a flex container with `flexDirection: "column"`); `display: "flex"` makes a row unless `flexDirection` is set, as in CSS |
| `flexShrink` | `0` (children do not shrink unless asked) |
| `alignContent` | `"flex-start"` (in grids, CSS's `"normal"`) |
| `position` | `"relative"` |
| `minWidth` / `minHeight` | `0` |
| `backgroundColor` | transparent |
| Text | black, 14pt, weight 400 |
| Border and outline color | the text color (CSS's `currentColor`) |

New views carry no style at all until you give them one, so unstyled wrappers cost nothing on the native side.

## Colors

In Rust, colors are typed values: `rgb(0x0099ff)`, `rgba(0x0099ffcc)`, `hsla(..)`, `white()`, `black()`, and Tailwind's palette as `nsh_core::element::palette` (`BLUE.shade(500)`). Color methods take an `AdaptiveColor`, a light and a dark value: `AdaptiveColor::rgb(0xffffff, 0x0d1117)` switches with the system appearance natively, with no render. Colors from the app's theme (`theme().primary` from `nsh_base`) are adaptive too ([Rust](./rust.md#theme)).

In TSX, color properties accept CSS color strings:

| Form | Example |
|---|---|
| Hex | `"#09f"`, `"#09fc"`, `"#0099ff"`, `"#0099ffcc"` |
| `rgb()` / `rgba()` | `"rgb(0, 153, 255)"`, `"rgba(0, 0, 0, 0.5)"`, `"rgb(0 0 0 / 10%)"` |
| `hsl()` / `hsla()` | `"hsl(210 100% 50%)"` |
| `oklch()` / `oklab()` | `"oklch(62.3% 0.214 259.8)"` |
| Named | `"white"`, `"black"`, `"transparent"`, `"rebeccapurple"`, ... |
| `currentColor` | `"currentColor"`: the text color, also a Canvas `fillStyle`/`strokeStyle` (the Canvas view's text color) and inside a gradient, a shadow, a `drop-shadow()` or a `color-mix()` (`"color-mix(in srgb, currentColor 50%, transparent)"`); classes write it `bg-current`, `border-current/50`, `tint-current` (an image tint), `bg-[color-mix(in_srgb,currentColor_50%,transparent)]` |

For dark mode in TSX, read [`colorScheme()`](../modules/nsh.md#device) from `nsh`, an accessor that follows the system appearance, or use Tailwind's `dark:` variant:

```tsx tabs
import { Text, View } from "nsh";
import { colorScheme } from "nsh";

const palette = () =>
  colorScheme() === "dark"
    ? { background: "#0d1117", text: "#e6edf3" }
    : { background: "#ffffff", text: "#1f2328" };

<View style={{ flex: 1, backgroundColor: palette().background }}>
  <Text style={{ color: palette().text }}>Follows the system appearance</Text>
</View>
```

```rust tabs
view()
    .flex_1()
    .bg(AdaptiveColor::rgb(0xffffff, 0x0d1117))
    .child(text("Follows the system appearance").text_color(AdaptiveColor::rgb(0x1f2328, 0xe6edf3)))
```

For styles other than colors, `.dark(|s| ..)` in Rust applies styles in dark appearance, and `dark()` reads the appearance. The default text color is black in both appearances: set colors explicitly in apps that support dark mode.

## Borders and corners

```tsx tabs
<View
  style={{
    borderWidth: 1,
    borderColor: "#d0d7de",
    borderStyle: "dashed",          // "solid" | "dashed" | "dotted"
    borderRadius: 12,
    borderTopLeftRadius: 24,        // per corner, overrides borderRadius
    borderBottomWidth: 3,           // per side
    borderBottomColor: "#0969da",
  }}
/>
```

```rust tabs
view()
    .border_1()
    .border_color(rgb(0xd0d7de))
    .border_dashed()               // .border_solid() | .border_dashed() | .border_dotted()
    .rounded(px(12.0))
    .rounded_tl(px(24.0))          // per corner, overrides .rounded(..)
    .border_b(px(3.0))             // per side
    .border_b_color(rgb(0x0969da))
```

- **Widths and colors** per side: `borderTopWidth`, `borderRightWidth`, ..., `borderTopColor`, ..., which keep their side in either direction; and `borderStartWidth`, `borderEndWidth`, `borderStartColor`, `borderEndColor`, which follow the [layout direction](./layout.md#right-to-left) (`.border_t(..)`, `.border_t_color(..)`, `.border_s(..)`, `.border_e_color(..)`, ... in Rust).
- **The color** of a side whose width is set and whose color is not is the text color, as CSS's `currentColor`: `{ borderWidth: 1, color: "#0969da" }` draws a blue border.
- **Radii** per corner: `borderTopLeftRadius`, `borderTopRightRadius`, `borderBottomRightRadius`, `borderBottomLeftRadius`, and `borderTopStartRadius` / `borderTopEndRadius` / `borderBottomStartRadius` / `borderBottomEndRadius` (top start, top end, bottom start, bottom end), which follow the [layout direction](./layout.md#right-to-left) (`.rounded_tl(..)`, ..., `.rounded_ss(..)`, `.rounded_se(..)`, `.rounded_es(..)`, `.rounded_ee(..)` in Rust, and the presets `.rounded_lg()`, `.rounded_full()`, ...).
- **`borderCurve: "continuous"`** (`.border_curve(BorderCurve::Continuous)`, the class `corner-squircle`) draws superellipse corners, whose curvature eases into the edges, like iOS app icons: on iOS, Android, macOS, Linux and Windows, and on the web where the browser has CSS `corner-shape` (Chromium); elsewhere circular corners of the same radius. A pill (`borderRadius` of half the height) stays a pill.
- **`overflow: "hidden"`** (`.overflow_hidden()`) clips children to the rounded shape. What it clips away is clipped in layout too: it does not reach an enclosing scroll view's content size, so a box that lays a child out wider than itself and scales it down with a `transform` (transforms do not affect layout) leaves the scroll view alone.

Radii larger than half the side are clamped, so `borderRadius: 9999` (`.rounded_full()`) makes a circle or a pill.

## Shadows

Views cast CSS's `boxShadow`, and Android adds its material elevation:

```tsx tabs
// CSS box-shadow: several, comma separated, with spread and inset
<View style={{ boxShadow: "0 1px 2px rgba(0,0,0,0.08), 0 8px 24px rgba(0,0,0,0.12)" }} />
<View style={{ boxShadow: "inset 0 2px 4px rgba(0,0,0,0.15)" }} />

// Android's material elevation (a prop, not a style)
<View android={{ elevation: 6 }} style={{ backgroundColor: "#ffffff", borderRadius: 12 }} />
```

```rust tabs
// CSS box-shadow: several layers, with spread and inset.
view().shadow([
    BoxShadow { offset_y: px(1.0), blur: px(2.0), color: rgba(0x00000014).into(), ..BoxShadow::default() },
    BoxShadow { offset_y: px(8.0), blur: px(24.0), color: rgba(0x0000001f).into(), ..BoxShadow::default() },
])
view().shadow([BoxShadow { offset_y: px(2.0), blur: px(4.0), color: rgba(0x00000026).into(), inset: true, ..BoxShadow::default() }])

// A preset in a color of its own.
view().shadow_lg().shadow_color(rgba(0x0969da66))

// Android's material elevation.
view().elevation(px(6.0)).bg(white()).rounded(px(12.0))
```

`boxShadow` follows CSS: `offsetX offsetY blur spread color`, `inset` for inner shadows. It also takes its layers as numbers, the form for values that change, which builds no string: `boxShadow: [{ x: 0, y: 6, blur: 18, spread: 0, color: "#0000004d", inset: false }]` (only `x` and `y` required; a layer without a color is the text color). Rust takes the layers, `.shadow([BoxShadow { .. }])`. Shadows follow the view's rounded shape, and a transition animates them (`transitionProperty: "boxShadow"`, `.transition_shadow()`). Tailwind's presets are `.shadow_sm()`, `.shadow_md()`, `.shadow_lg()`, ... in Rust, and `.shadow_color(..)` recolors their layers. A shadow that follows a transparent view's content (the glyphs of an icon, say) is a `filter: "drop-shadow(...)"` ([Filters](#filters-and-blending)); text has `textShadow` ([Text](./text.md)).

> [!NOTE]
> On Android, shadows need a background: a view with a transparent background (a text without one, for example) casts no shadow.

## Gradients

`backgroundImage` takes CSS gradients, drawn over the background color; in Rust, `.bg_linear(angle)`, `.bg_radial()` and `.bg_conic(angle)` with the stops `.gradient_from(..)`, `.gradient_via(..)` and `.gradient_to(..)`, as Tailwind's `bg-linear-*` with `from-*`, `via-*` and `to-*`. In TSX, several gradients are separated by commas.

```tsx tabs
<View style={{ height: 120, borderRadius: 16, backgroundImage: "linear-gradient(135deg, #54aeff, #8250df)" }} />
<View style={{ backgroundImage: "radial-gradient(circle at top left, #fff8c5, #fd8c73)" }} />
<View style={{ backgroundImage: "conic-gradient(red, yellow, lime, aqua, blue, magenta, red)" }} />
<View style={{ backgroundImage: "linear-gradient(90deg, #8250df 0 12px, #54aeff 12px)" }} />
```

```rust tabs
view().h(px(120.0)).rounded(px(16.0)).bg_linear(deg(135.0)).gradient_from(rgb(0x54aeff)).gradient_to(rgb(0x8250df))
view().bg_radial().gradient_from(rgb(0xfff8c5)).gradient_to(rgb(0xfd8c73))
view().bg_conic(deg(0.0)).gradient_from(rgb(0xff0000)).gradient_via(rgb(0x00ff00)).gradient_to(rgb(0x0000ff))
view()
    .bg_linear_to_r()
    .gradient_from(rgb(0x8250df))
    .gradient_from_position(percentage(0.3))
    .gradient_to(rgb(0x54aeff))
    .gradient_to_position(percentage(0.3))
```

Color stops are placed by percentages or lengths (`px`, `pt`, `rem`; plain numbers are points) along a linear or radial gradient, and by percentages or angles (`deg`, `turn`, `rad`, `grad`) around a conic one. A stop with two positions (`#8250df 0 12px`) is a band of one color, as are two stops at the same position. Lengths are measured along the gradient line at the view's current size, so a 12px band stays 12px wide as the view resizes.

Colors mix between stops as in CSS: in the space a gradient names (`linear-gradient(in oklab, …)`; also `srgb`, `srgb-linear`, `xyz`, `oklch` with a hue method such as `longer hue`, and `hsl`), and otherwise in sRGB when every color is a hex, `rgb()`, `hsl()` or named color, and in Oklab when one is `oklch()`, `oklab()`, `lab()`, `lch()` or `color()`.

`repeating-linear-gradient`, `repeating-radial-gradient` and `repeating-conic-gradient` repeat their stops past the last one, as in CSS: the distance from the first stop to the last is one period. They draw hatching, ruled lines and grids:

```tsx
// Diagonal hatching: a 1px line every 8px.
<View style={{ backgroundImage: "repeating-linear-gradient(45deg, #d0d7de 0 1px, transparent 1px 8px)" }} />
// A page grid: two ruled layers, one across and one down.
<View style={{ backgroundImage: "repeating-linear-gradient(0deg, #eaeef2 0 1px, transparent 1px 24px), repeating-linear-gradient(90deg, #eaeef2 0 1px, transparent 1px 24px)" }} />
```

Text elements do not draw gradients on iOS.

### Gradient text

`backgroundClip: "text"` draws the background only inside the glyphs of the text it is set on; set it on the `Text` itself, not on a container around it. With a transparent text color, the gradient becomes the text's color. In Rust it is `.bg_clip_text()`; in classes, `bg-clip-text`:

```tsx
<Text style={{ color: "transparent", backgroundImage: "linear-gradient(90deg, #54aeff, #8250df)", backgroundClip: "text" }}>
  Gradient
</Text>
<Text class="bg-clip-text text-transparent bg-linear-to-r from-sky-500 to-purple-600">Gradient</Text>
```

GPUI cannot fill glyphs with a gradient: it draws the text in the gradient's first visible color, and no box behind it. Windows fills the glyphs with the top gradient layer only. In a terminal each character takes the gradient's color at its place.

## Filters and blending

| Property | Value | Rust |
|---|---|---|
| `filter` | CSS filters of the view and its content: `brightness()`, `contrast()`, `grayscale()`, `hue-rotate()`, `invert()`, `saturate()`, `sepia()`, `opacity()`, `blur()`, `drop-shadow()` (without a color, in the text color, as in CSS); several separated by spaces | `.brightness(n)`, `.contrast(n)`, `.grayscale(n)`, `.hue_rotate(angle)`, `.invert(n)`, `.saturate(n)`, `.sepia(n)`, `.blur(px(..))` |
| `backdropFilter` | Filters of what is behind the view: `"blur(10px)"` (frosted glass) | `.backdrop_blur(px(10.0))`, `.backdrop_saturate(n)`, ... |
| `glassEffect` | `"regular"` or `"clear"` for Apple's Liquid Glass on iOS 26 and macOS 26 and later, and a matching glass material on Android 13 and later; `"none"` (the default) uses `backdropFilter` | `.glass_effect(GlassEffect::Regular)` |
| `glassTintColor` | On iOS 26, macOS 26 and Android 13, a color the glass takes on; `null` (the default) restores the system's own | `.glass_tint_color(color)` / `.glass_tint_color(None)` |
| `mixBlendMode` | How the view blends with what is behind it: `"multiply"`, `"screen"`, `"overlay"`, ... | `.mix_blend_mode(BlendMode::Multiply)` |

```tsx tabs
<Image src={photo} style={{ width: 120, height: 120, filter: "grayscale(1) contrast(1.2)" }} />
<View style={{ position: "absolute", bottom: 0, left: 0, right: 0, padding: 12, backgroundColor: "rgba(255,255,255,0.4)", backdropFilter: "blur(12px)" }} />
```

```rust tabs
image(photo).size(px(120.0)).grayscale(1.0).contrast(1.2)
view()
    .absolute()
    .bottom_0()
    .left_0()
    .right_0()
    .p_3()
    .bg(rgba(0xffffff66))
    .backdrop_blur(px(12.0))
```

Platform support differs:

| | iOS | Android |
|---|---|---|
| `filter` on views | `opacity`, `brightness` up to 1 and `drop-shadow` only | All, from Android 12 (API 31); color filters only below |
| `filter` on images | Every color filter and `blur` | As views |
| `backdropFilter` | A system blur material, approximating the radius | From Android 12 (API 31) |
| `mixBlendMode` | Yes | From Android 10 (API 29) |

The web, Windows and Linux apply every filter to views; macOS applies `blur()` in addition to the filters iOS supports on views (and matches iOS on images); GPUI draws the color filters and `drop-shadow()`. On macOS, `brightness()` below 1 on an opaque background is a black veil, as on iOS; above 1, or below 1 on a transparent background, it multiplies the colors as CSS does, which the screenshot fallback, shader input pictures and page transitions do not show. The backdrop filter is a blur on iOS, macOS and Android, every filter on the web and Windows (on Windows, a popover or menu shown beyond its window reads nothing behind it there: use `windows={{ backdrop }}` for the system's blur); Linux and GPUI draw none, and GPUI draws views in the normal blend mode. Of a `filter` with several `drop-shadow()`s, iOS, macOS and Android draw the last. `mixBlendMode` blends the view with everything drawn behind it.

On iOS, `ios={{ backdropMaterial: "regular" }}` selects the system material used by a
`backdropFilter` blur. Values are `"ultraThin"` (the default), `"thin"`, `"regular"`, `"thick"`,
and `"chrome"`. Pair the prop with a positive blur radius to show the material. Rust uses
`.backdrop_material(BackdropMaterial::Regular)` alongside `.backdrop_blur(px(30.0))`.
The radius approximates material strength: NSH applies a fraction of the chosen material,
reaching full strength at 30 points. The light or dark variant follows the view's background color.
These choices map to Apple's [system blur materials](https://developer.apple.com/documentation/uikit/uiblureffect/style/systemmaterial).

```tsx tabs
<View ios={{ backdropMaterial: "regular" }} style={{ height: 64, backdropFilter: "blur(30px)" }} />
```

```rust tabs
view().backdrop_blur(px(30.0)).backdrop_material(BackdropMaterial::Regular)
```

`glassEffect` draws Liquid Glass behind a view's content on iOS 26 and macOS 26 and later. Android 13 and later
draw a glass material of their own with the same look: a frosted body, a refracting edge and a thin rim. `"regular"`
uses the standard material; `"clear"` takes less color from the background. Pair it with `backdropFilter` for the
blur shown on earlier systems and other platforms. The glass follows the view's size and rounded corners.

Glass belongs to no particular container: any view can have it, the window's sidebar as well as the panel of a
`Dialog`, a `Sheet`, a `Popover`, a `HoverCard` or a menu, which take it through their `class` / `style` or
`popupClass` / `popupStyle`. A popover that reaches past the window, in a panel of its own on macOS, still takes in
the window's content behind it. The classes `glass`, `glass-clear` and `glass-none` set `glassEffect` (`"regular"`,
`"clear"`, `"none"`). Leave the panel's background transparent or lightly translucent: an opaque fill is drawn over
the glass and hides it.

Add `interactive` after the material (`"regular interactive"`, `"clear interactive"`) to let the glass react to
presses on iOS 26, macOS 27 and Android 13 and later: it swells and its highlight follows the finger or pointer. Interactive
glass clips its content to the glass shape even with `overflow: "visible"`. On iOS and macOS it also takes the touches that
land on it; on Android, glass without a press or pan handler leaves them to the views around it, so a list still scrolls
from a glass header inside it. Elsewhere it is the plain material. In Rust, pass `GlassEffect::Regular.interactive()`.

```tsx tabs
<View onPress={onAction} style={{ height: 36, paddingHorizontal: 18, borderRadius: 18, backdropFilter: "blur(20px)", glassEffect: "regular interactive" }}>
  <Text>Share</Text>
</View>
```

```rust tabs
view()
    .h(px(36.0))
    .px(px(18.0))
    .rounded(px(18.0))
    .backdrop_blur(px(20.0))
    .glass_effect(GlassEffect::Regular.interactive())
    .on_press(on_action)
    .child(text("Share"))
```

```tsx
<Sheet open={open()} onOpenChange={(e) => open.set(e.open)} popupClass="rounded-t-3xl glass backdrop-blur-xl p-6">
  <Text>Shared with 3 people</Text>
</Sheet>
```

`glassTintColor` tints that glass on iOS 26, macOS 26 and Android 13: `null` (or removing the key) restores the system's default.
An explicit transparent color is a tint, not a reset. It draws nothing without `glassEffect`, and the blur fallback
on earlier systems is unchanged. Rust accepts static colors directly or a `Signal<Option<AdaptiveColor>>`:

```rust
let tint = signal(Some(AdaptiveColor::rgb(0xffd278, 0xffd278)));
let panel = view().glass_effect(GlassEffect::Regular).glass_tint_color(tint);
// In the corresponding UI actions:
tint.set(None); // restore the native default
tint.set(Some(AdaptiveColor::rgb(0x5080ff, 0x5080ff)));
```

```tsx
<View style={{ height: 80, borderRadius: 16, backdropFilter: "blur(12px)", glassEffect: "regular", glassTintColor: "rgba(255, 210, 120, 0.35)" }} />
```

On macOS, `macos={{ backdrop: { material, blending, state } }}` selects an `NSVisualEffectView` material of its
own, with or without a blur. `material` is one of `"titlebar"`, `"selection"`, `"menu"`, `"popover"` (the
default), `"sidebar"`, `"headerView"`, `"sheet"`, `"windowBackground"`, `"hudWindow"`,
`"fullScreenUI"`, `"toolTip"`, `"contentBackground"`, `"underWindowBackground"` or
`"underPageBackground"`; `blending` is `"withinWindow"` (the default) or `"behindWindow"`; `state` is
`"followsWindowActiveState"`, `"active"` (the default) or `"inactive"`. An explicit backdrop wins over
`glassEffect` and `backdropFilter`; without it, macOS keeps the glass on macOS 26 and later and the blur
elsewhere. Rust uses `.macos_backdrop(backdrop)` with a `MacOsBackdrop` (the struct is `#[non_exhaustive]`: start from
`MacOsBackdrop::default()` and set `material`, `blending` and `state`); `None` (the default) leaves the fallback.
`"behindWindow"` shows what is behind the window only in a transparent one. Window attributes can request this;
a custom Rust host can also use `AppOptions { transparent: true, .. }` as an initial default, overridden by explicit
main-window attributes and later window updates. Standard hosts default to opaque windows, and a view's blending
never enables transparency. An embedded `AppView` leaves its host window unchanged.

```tsx
<View macos={{ backdrop: { material: "hudWindow", blending: "behindWindow" } }} style={{ height: 64 }} />
```

On Windows 11 and later, `windows={{ backdrop: { material: "blur" } }}` fills the view's box, inside its corners, with the
system's blur of what is behind the window, below the view's own background, border and content; a translucent
background tints it. Like `"behindWindow"`, it shows only in a transparent window. In an opaque window, on an earlier
Windows, or when the system cannot make the blur, nothing is drawn under the view and the rest of it draws as always.
The system decides how it looks, and it keeps following what is behind the window while the window is inactive. Rust
uses `.windows_backdrop(Some(WindowsBackdrop::default()))`; `None` (the default) draws none. While a window shows such a
view, the windows of native components that bring their own (see [Native components](./native-components.md)) sit below
NSH's content instead of above it. A window that shows such a view draws every frame whole, the blur is clipped to the
rectangle around its ancestors' clips (it can show past an ancestor's rounded corners), and a view inside a `filter`, a
`mixBlendMode` or a 3D transform shows none.

```tsx
<View windows={{ backdrop: { material: "blur" } }} style={{ height: 64, borderRadius: 12, backgroundColor: "rgba(255, 255, 255, 0.4)" }} />
```

### Progressive blur

A blur that grows along an edge, as under a header or over a photo's caption, is layers of `backdropFilter`, each stronger than the last and masked in further along with `maskImage`. Five layers doubling their radius hide the steps:

```tsx
const LAYERS = 5;

function ProgressiveBlur(props: { radius: number; style: ViewStyle }) {
  return (
    <View style={{ pointerEvents: "none", ...props.style }}>
      <Each of={Array.from({ length: LAYERS }, (_, i) => i)}>
        {(i) => (
          <View
            style={{
              position: "absolute",
              left: 0,
              right: 0,
              top: 0,
              bottom: 0,
              backdropFilter: `blur(${props.radius / 2 ** (LAYERS - 1 - i())}px)`,
              maskImage: `linear-gradient(to bottom, transparent ${(i() / LAYERS) * 100}%, black ${((i() + 1) / LAYERS) * 100}%)`,
            }}
          />
        )}
      </Each>
    </View>
  );
}
```

In Rust, use `.mask_linear(deg(90.0), [transparent_black(), black(), transparent_black()])` to fade both edges, `.mask_radial([black(), transparent_black()])` for a centered radial fade, and `.mask_none()` to clear it. Angles and stop vectors accept signals or closures; an empty stop vector clears the mask. Positions use `(color, percentage(0.2))` or `(color, px(12.0))`.

A masked `backdropFilter` draws the blur alone, without the system material's tint, at its exact radius, on iOS and macOS too. Each layer blurs what the window shows on every frame, so keep the layers few and the area small. Linux and GPUI draw no `backdropFilter`, so give the region a fading `backgroundImage` where the text over it must stay readable.

GPUI draws no `maskImage` yet: a masked view draws whole, so a fade made with a mask is a hard edge there.

## Outlines, opacity and visibility

- `outlineWidth`, `outlineColor`, `outlineStyle`, `outlineOffset` (`.outline(..)`, `.outline_color(..)`, `.outline_dashed()`, `.outline_offset(..)`): a line outside the border that takes no space (negative offsets draw inside). `outlineStyle: "none"` (or `"hidden"`, `.outline_none()`) hides the outline whatever its width, as in CSS.
- `opacity` (`.opacity(n)`): 0 to 1, applied to the view and its children.
- `visibility: "hidden"` (`.invisible()` in Rust): the view is not drawn but keeps its space, and screen readers skip it and its subtree, as in a browser. On a span (a `Text` inside a `Text`) it hides the span's characters in place, and copies leave them out too ([Text element](../elements/text.md#hidden-spans)). `display: "none"` (`.hidden()`) removes it from layout.
- `zIndex` (`.z_index(n)`): the order among siblings, also the native stacking order (stable for equal values).
- `cursor` (`.cursor(..)`, `.cursor_pointer()`): the pointer shape over the view, for pointers and desktops.

## Transforms

Transforms are CSS's. In TSX, `translate`, `rotate` and `scale` are properties of their own and `transform` takes CSS's string of functions or a list of steps; they compose in CSS's order, `translate`, then `rotate`, then `scale`, then `transform`, whatever the order of the keys. In Rust, transforms are methods (`.translate_x(..)`, `.rotate(..)`, `.scale(..)`, ...) composed in the same order:

```tsx tabs
<View style={{ translate: "20px 0", rotate: "-8deg", scale: 0.9 }} />
<View style={{ transform: "perspective(600px) rotateY(35deg)", backfaceVisibility: "hidden" }} />
<View style={{ transformOrigin: "top left", rotate: "30deg" }} />
```

```rust tabs
view().translate_x(px(20.0)).rotate(deg(-8.0)).scale(0.9)
view().perspective(px(600.0)).child(view().rotate_y(deg(35.0)).backface_hidden())
view().origin_top_left().rotate(deg(30.0))
```

| Property | Value |
|---|---|
| `translate` | `"10px 20px"`, `"-50% 0"` (percentages of the view's own size), a number (points along x), or `[x, y]` with a number, a string or an animated value per axis |
| `rotate` | `"45deg"`, `"0.25turn"`, about an axis `"x 90deg"`, a number (degrees) or an animated value (degrees) |
| `scale` | `1.5`, `"150%"`, `"1 2"` (x and y), an animated value (both axes) or `[x, y]` |
| `transform` | CSS's functions: `translate()`, `translateX()`, `translateY()`, `scale()`, `scaleX()`, `scaleY()`, `rotate()` / `rotateZ()`, `rotateX()`, `rotateY()`, `skew()`, `skewX()`, `skewY()`, `perspective()`; lengths in `px` (translations also `%`), angles in `deg`, `rad` or `turn`; `"none"`; or a list of steps (`[{ perspective: 800 }, { rotateY: angle }]`) whose amounts may be animated values |

Each is a property of its own, as with classes: a style's `scale` replaces a `scale-95` class and keeps its `rotate-3`. Animated values move `translate`, `rotate` and `scale` natively; for what CSS's string cannot hold with an animated amount, such as a 3D rotation, give `transform` a list of steps: `translateX`, `translateY`, `scale`, `scaleX`, `scaleY`, `rotate` (`rotateZ`), `rotateX`, `rotateY`, `skewX`, `skewY` and `perspective` ([Animation](./animation.md)). A style's `transform` is one form or the other, so a perspective before animated steps is a step of the list.

Rust's `.perspective(..)` is CSS's `perspective` property, as Tailwind's `perspective-*`: it gives the view's children their depth, while the `perspective()` function of a `transform` applies to the view's own transform. `transformOrigin` takes keywords, percentages and lengths (`"top left"`, `"50% 0"`, `[10, 20]`; `.origin_top_left()`, `.transform_origin(..)` in Rust); the default is the center. Transforms do not affect layout: siblings are placed as if the view were untransformed.

Android draws skews from Android 10. GPUI cannot turn an image's pixels: a rotated or skewed `Image` is drawn upright at its own size, centered where it would be.

## Transitions

A view animates changes of its own style when you name what to animate. The animation runs natively; none of your code runs per frame.

```tsx tabs
<View
  onPress={() => open.set(!open())}
  style={{
    width: 150,
    height: 72,
    borderRadius: open() ? 36 : 12,
    backgroundColor: open() ? "#8250df" : "#54aeff",
    translate: open() ? 120 : 0,
    transitionProperty: "all",
    transitionDuration: 300,
    transitionTimingFunction: "ease-in-out",
  }}
/>
```

```rust tabs
let open = signal(false);

view()
    .on_press(move || open.update(|o| *o = !*o))
    .w(px(150.0))
    .h(px(72.0))
    .rounded(move || px(if open.get() { 36.0 } else { 12.0 }))
    .bg(move || if open.get() { rgb(0x8250df) } else { rgb(0x54aeff) })
    .translate_x(move || px(if open.get() { 120.0 } else { 0.0 }))
    .transition_all()
    .duration(300.0)
    .ease_in_out()
```

| Property | Value | Rust |
|---|---|---|
| `transitionProperty` | What animates: `"all"`, or names separated by commas: colors (`"colors"`, `"backgroundColor"`, `"borderColor"`, ...), `"opacity"`, `"transform"` (every transform property), `"boxShadow"`, `"borderRadius"` / `"borderWidth"`, `"filter"` (lone `blur()` radius), `"clip-path"`, `"mask-image"` | `.transition()`, `.transition_all()`, `.transition_colors()`, `.transition_opacity()`, `.transition_transform()`, `.transition_shadow()`, `.transition_filter()`, `.transition_clip_path()`, `.transition_mask()` |
| `transitionDuration` | `300`, `"300ms"`, `"0.3s"` | `.duration(300.0)` |
| `transitionDelay` | As the duration | `.delay(100.0)` |
| `transitionTimingFunction` | `"linear"`, `"ease"`, `"ease-in"`, `"ease-out"`, `"ease-in-out"`, `"cubic-bezier(x1, y1, x2, y2)"`, `"spring(stiffness, damping)"`, `"spring(stiffness, damping, mass)"` | `.ease_linear()`, `.ease_in()`, `.ease_out()`, `.ease_in_out()`, `.ease_bezier(x1, y1, x2, y2)`, `.ease_spring(Spring { .. })` |

A `cubic-bezier()` whose `y` goes past 0..1 overshoots, as in CSS (`"cubic-bezier(0.3, 1.25, 0.6, 1)"`). `spring()` runs
the transition on a spring's physics instead: its stiffness, its damping (the coefficient, not a ratio) and its mass
(1 when left out), from rest. A spring times itself, lasting until it settles, so `transitionDuration` is not used;
`"spring(620, 36)"` passes its target by about 4% and settles in about 380 ms. The class is `ease-spring-[620,36]`
(`ease-spring-[620,36,1]` with the mass), and a popup's exit waits for its spring as for any transition. A
spring that interrupts another keeps its speed: a panel sent back halfway slows down and turns.

```tsx tabs
<View class="transition-transform ease-spring-[620,36]" style={{ scale: open() ? 1 : 0.95 }} />
```

```rust tabs
view()
    .transition_transform()
    .ease_spring(Spring { stiffness: 620.0, damping: 36.0, ..Spring::default() })
    .scale(move || if open.get() { 1.0 } else { 0.95 })
```

Sizes and positions are layout, not style, and do not transition; animate layout changes with `LayoutAnimation` or drive values with native animations ([Animation](./animation.md)).

### Keyframe animations

`animationName` runs one of Tailwind's built-in keyframe animations natively: `"spin"`, `"ping"`, `"pulse"` or `"bounce"`, with `animationDuration`, `animationDelay`, `animationTimingFunction` and `animationIterationCount` (a number or `"infinite"`), in any order. In Rust, `.animate_spin()`, `.animate_ping()`, `.animate_pulse()` and `.animate_bounce()` run them with Tailwind's timing, and `.animation(KeyframeAnimation::new(..))` with your own:

```tsx tabs
<View style={{ width: 24, height: 24, borderRadius: 4, backgroundColor: "#0969da", animationName: "spin", animationDuration: 1000, animationIterationCount: "infinite", animationTimingFunction: "linear" }} />
```

```rust tabs
view()
    .size(px(24.0))
    .rounded(px(4.0))
    .bg(rgb(0x0969da))
    .animation(KeyframeAnimation::new(Keyframes::Spin).duration(1000.0).easing([0.0, 0.0, 1.0, 1.0]))
```

## Press feedback

Press feedback is the app's styles for the pressed state, applied natively without a round trip to your code; the hovered, focused and disabled states take styles the same way (`.hover(..)`, `.focus(..)`, `.disabled_style(..)` in Rust; `hoverStyle`, `focusStyle` and `disabledStyle`, or `hover:`, `focus:`, `disabled:`, in TSX):

| Rust | TSX | Effect while pressed |
|---|---|---|
| `.active(\|s\| s.opacity(0.6))` | `activeStyle={{ opacity: 0.6 }}` | The view fades to this opacity |
| `.active(\|s\| s.bg(rgb(0xeaeef2)))` | `activeStyle={{ backgroundColor: "#eaeef2" }}` | The background becomes this color |
| `.ripple(Ripple { color: Some(rgba(0x00000022).into()), ..Ripple::default() })` | `android={{ ripple: { color: "#0002" } }}` | Android's material ripple |
| `.active(\|s\| s.bg(ZINC.shade(100)).scale(0.95))` | `class="active:bg-zinc-100 active:scale-95"` | Any style |

See [Touch and gestures](./touch-and-gestures.md).

## Extensions

These keys and classes carry what native platforms do beyond CSS:

| Key | Class | What it does |
|---|---|---|
| `placeholderColor` | `placeholder:text-*` | An `<Input>`'s placeholder color |
| `selectionColor` | `selection:bg-*` | The selection highlight of an `<Input>` or a selectable `<Text>`: an opaque color is a tint drawn at the opacity of the system's own highlight, a translucent one the highlight as written (`selection:bg-primary/20`) |
| `tintColor` | `tint-*` | Recolors an `<Image>`'s opaque pixels (template images, icons) |
| `borderCurve` | | `"continuous"`: corners that ease into the edges, as the system's own (Apple's continuous corners) |
| `glassEffect` | | Apple's Liquid Glass behind the view on iOS 26 and macOS 26, a matching material on Android 13, the `backdropFilter` elsewhere |
| `glassTintColor` | | The tint of that glass on iOS 26, macOS 26 and Android 13; `null` restores the native default |
| `writingDirection` | | A text's base direction, `"auto"` (the default: from its content, as the platforms' text views do), `"ltr"` or `"rtl"`; `direction` sets the layout's |
| `textAlignVertical` | | Where text shorter than its `<Text>` box sits: `"top"` (the default), `"center"` or `"bottom"` |
| `textAlign: "auto"` | | The text's natural side, by its direction (the default) |
| `selectedStyle` | `selected:` | The style while `accessibilityState.selected` is `true` (a selected `Button`, a tab) |
| `transitionTimingFunction: "spring(…)"` | `ease-spring-[…]` | Transitions on a spring's stiffness, damping and mass, lasting until it settles ([Transitions](#transitions)) |
| | `ios:`, `android:`, `web:` | Classes for one platform (`ios:pt-2`) |

Values that change also take numbers where CSS takes a string: `transform` as a list of steps, `translate` and `scale` as `[x, y]`, `boxShadow` and `textShadow` as layers.

## Related

- [Tailwind](./tailwind.md): the same styles as classes, with variants for dark mode, pressed states and breakpoints, and their typed equivalents.
- [Layout](./layout.md) and [Text](./text.md).
- [Style reference](../modules/style-reference.md): every style property and its type.
