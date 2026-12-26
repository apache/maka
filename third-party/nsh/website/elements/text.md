---
title: Text
description: "The element that draws text: nested spans, links, line limits, font scaling, inline views and text layout events."
order: 20
group: primitives
demo: el-text
---

# Text

`Text` draws a paragraph. It is the element that shows strings: a string child of a `View` draws nothing. The
paragraph is typeset natively (CoreText on iOS and Mac Catalyst, `StaticLayout` on Android) and measured on the engine
thread, so the main thread only draws it. Rust makes one with `text(content)`, TSX with `<Text>` from `nsh`.

```tsx tabs
<Text style={{ fontSize: 16, lineHeight: 24, color: "#1f2328" }}>
  Read the <Text style={{ fontWeight: "700" }}>terms</Text> before you continue.
</Text>
```

```rust tabs
use nsh_core::prelude::*;

text("Read the ")
    .text_base()
    .line_height(px(24.0))
    .text_color(rgb(0x1f2328))
    .child(text("terms").font_weight(FontWeight::BOLD))
    .child(" before you continue.")
```

`text(..)` takes a string, a `SharedString`, a signal or a closure (`text(move || format!("{} items", count.get()))`):
a closure or a signal updates the text in place when what it reads changes.

## Spans

A text inside a text is a span of the same paragraph, not a separate view. Spans inherit the text styles of the
paragraph (`color`, `fontSize`, `fontWeight`, …) and override what they set. The whole block is one native view. In
Rust, `text(..)` shows its content and then its children: `.child(text(..))` adds a span, `.child("…")` a plain run.

```tsx tabs
<Text style={{ fontSize: 17 }}>
  <Text style={{ fontWeight: "300" }}>Light </Text>
  <Text style={{ fontWeight: "bold" }}>Bold </Text>
  <Text style={{ fontStyle: "italic", color: "#8250df" }}>Italic</Text>
</Text>
```

```rust tabs
text("")
    .text_size(px(17.0))
    .child(text("Light ").font_weight(FontWeight::LIGHT))
    .child(text("Bold ").font_weight(FontWeight::BOLD))
    .child(text("Italic").italic().text_color(rgb(0x8250df)))
```

### Span backgrounds

A span with a background fills the box of its characters, behind them: as tall as its font (the ascent above the
baseline and the descent below it, whatever the line height), and on every line it wraps to, each line's part a box of
its own with the span's corner radius. Spans inside it share its background unless they set their own. It is drawing
only: the text lays out as without it, and a selectable text copies the span's characters with the rest. Inline code
is a span:

```tsx tabs
<Text style={{ userSelect: "text", fontSize: 15, lineHeight: 22 }}>
  {"Run "}
  <Text style={{ fontFamily: "ui-monospace", fontSize: 13, backgroundColor: "#eff1f3", borderRadius: 4 }}>
    {" cargo test "}
  </Text>
  {" before you commit."}
</Text>
```

```rust tabs
text("Run ")
    .text_size(px(15.0))
    .line_height(px(22.0))
    .select_text()
    .child(
        text(" cargo test ")
            .font_family("ui-monospace")
            .text_size(px(13.0))
            .bg(rgb(0xeff1f3))
            .rounded(px(4.0)),
    )
    .child(" before you commit.")
```

The Tailwind classes work the same way: `<Text class="bg-gray-100 rounded px-1">`. Horizontal padding takes room in the
line at the span's two ends and its background covers it, as a CSS inline box's does, and wraps with the span's text;
vertical padding grows the background above and below the text without changing the line's height, and borders leave
spans as they are. `verticalAlign: "super"` or `"sub"` (`align-super`, `align-sub`) raises or lowers a span's
characters, as `<sup>` and `<sub>` do (see [Text](../docs/text.md)).

### Hidden spans

`visibility: "hidden"` on a span (`.invisible()` in Rust, the class `invisible`) hides its characters where they
stand: they keep their place in the lines, so the text lays out exactly as when they show, and nothing of them is drawn
(glyphs, color emoji, decoration lines, background, shadow). Copying a selection and screen readers leave them out, and
their characters take no presses. Spans inside a hidden span are hidden with it, and so are views and images inside
it: they keep their place, are not drawn and take no presses. Showing it again (`visibility: "visible"`) draws the
characters where they already stand, without measuring the text again or moving anything, which suits revealing words
one by one at the end of a streamed paragraph:

```tsx tabs
<Text style={{ userSelect: "text" }}>
  The answer is <Text style={{ visibility: "hidden" }}>forty-two</Text>.
</Text>
```

```rust tabs
text("The answer is ")
    .select_text()
    .child(text("forty-two").invisible())
    .child(".")
```

Here the paragraph is as wide as "The answer is forty-two.", shows "The answer is", and copies as "The answer is .".

### Links

A span with a press handler is a link: a press on its characters goes to the span, a press elsewhere to the paragraph.
A span takes its hover styles (`hoverStyle`, `hover:`, `.hover(..)`) while the mouse is over its characters, and a
link its press styles (`activeStyle`, `active:`, `.active(..)`) while a press on it is in; the other runs of the
paragraph keep their look. Over a span inside a link, the link is the one hovered: style the link.
On Android, in a terminal and in a browser each link is also a stop of the keyboard focus: Tab reaches the links of a
paragraph in turn, and Return presses the focused one.

```tsx tabs
<Text style={{ fontSize: 15 }} onPress={() => log("the sentence")}>
  {"By continuing you agree to the "}
  <Text
    style={{ color: "#0969da" }}
    hoverStyle={{ textDecorationLine: "underline" }}
    onPress={() => open("terms")}
  >
    Terms of service
  </Text>
  .
</Text>
```

```rust tabs
text("By continuing you agree to the ")
    .text_size(px(15.0))
    .on_press(move || log("the sentence"))
    .child(
        text("Terms of service")
            .text_color(rgb(0x0969da))
            .hover(|s| s.underline())
            .on_press(move || open("terms")),
    )
    .child(".")
```

### Inline views and images

Any other element inside a text (a view, an image, even inside spans) is an inline attachment: it is laid out in the
text's content width as a CSS `inline-block` is (at its own size when narrower, wrapping its content when wider; a
percentage width is of the text's width), sits on the baseline (or where its `verticalAlign` style puts it: `"text-top"`, `"text-bottom"`,
`"middle"`, as in CSS; the line grows to hold it; on the baseline, a view that holds text stands by the baseline of
its first line of text, as an `inline-flex` box) and wraps with the words. It takes presses of its own.

```tsx tabs
<Text style={{ fontSize: 16, lineHeight: 26 }}>
  {"Made with "}
  <Image src={logo} style={{ width: 18, height: 18, borderRadius: 4 }} />
  {" NSH. Status "}
  <View style={{ backgroundColor: "#1a7f37", borderRadius: 9, paddingHorizontal: 7, height: 18, justifyContent: "center" }}>
    <Text style={{ color: "#ffffff", fontSize: 11, fontWeight: "700" }}>LIVE</Text>
  </View>
</Text>
```

```rust tabs
text("Made with ")
    .text_base()
    .line_height(px(26.0))
    .child(image(LOGO).size(px(18.0)).rounded(px(4.0)))
    .child(" NSH. Status ")
    .child(
        view()
            .bg(rgb(0x1a7f37))
            .rounded(px(9.0))
            .px(px(7.0))
            .h(px(18.0))
            .justify_center()
            .child(text("LIVE").text_color(white()).text_size(px(11.0)).font_weight(FontWeight::BOLD)),
    )
```

Attachments cut off by `numberOfLines` or an ellipsis are hidden. Copying a selectable text leaves an attachment out
unless it has a `copyText` (`.copy_text(..)`): then the copy gives that text in its place, as a browser copies an
inline image's `alt`. An inline formula copies as its source this way:

```tsx tabs
<Text>
  Area is{" "}
  <View copyText="$x^2$" accessibilityLabel="x squared">
    {formula}
  </View>{" "}
  here.
</Text>
```

```rust tabs
text("Area is ")
    .child(view().copy_text("$x^2$").label("x squared").child(formula))
    .child(" here.")
```

Copying the whole line gives `Area is $x^2$ here.`. Screen readers keep reading the view by its label. `copyText` is
read from the views and images in a text (and from the content a `renderMath` or `renderCustom` places there).
Nested text spans ignore it, as their characters are copied themselves.

### Whitespace

JSX text follows React's rules: lines are trimmed except at the text's ends, whitespace-only lines are dropped and the
remaining lines are joined with one space. Spaces on one line are kept (`{a} {b}` keeps its space). Write
`{" "}` or a string expression when a span needs a leading or trailing space. Rust strings are drawn as written.

## Props

Besides the [common props](./index.md#common-props) (with `style` typed as `TextStyle`):

| Prop | Rust | Type | Default | Description |
|---|---|---|---|---|
| `numberOfLines` (style) | `.number_of_lines(n)`, `.truncate()` | `number` | `0` | The most lines shown; `0` shows them all. |
| `textOverflow` (style) | `.text_overflow(EllipsizeMode::Middle)` | `"ellipsis" \| "clip" \| "ellipsis-start" \| "ellipsis-middle"` | `"ellipsis"` | How text that does not fit `numberOfLines` is cut: an ellipsis at its end, at its start or in its middle, or clipped. |
| `allowFontScaling` | `.allow_font_scaling(..)` | `boolean` | `true` | Follow the system text size setting. |
| `maxFontSizeMultiplier` | `.max_font_size_multiplier(..)` | `number` | `0` | The upper bound of the system scale; `0` is none. |
| `adjustsFontSizeToFit` | `.shrink_to_fit(min_scale)` | `boolean` | `false` | Shrink the font until the text fits its lines (`numberOfLines`) and its box. |
| `minimumFontScale` | `.shrink_to_fit(min_scale)` | `number` | | How far `adjustsFontSizeToFit` shrinks at most (0..1; at least 0.1). |
| `userSelect` (style) | `.select_text()`, `.select_none()` | `"auto" \| "none" \| "text"` | `"auto"` | `"text"`: the user can select ranges of the text: a long press selects a word, handles extend it, the edit menu copies it. `"auto"` takes the setting of the views around the text; with none set, text is not selectable, except in desktop browsers, where it is unless it is inside an interactive element; `"none"` keeps it unselectable there too. |
| `selectionColor` (style) | `.selection_color(..)` | `ColorValue` | the platform's accent | The selection's highlight and handles. An opaque color is a tint, which the highlight draws at the opacity of the system's own; a color with an alpha of its own is the highlight as written (`selection:bg-primary/20`). The handles take the color made opaque, as solid as the system's; a transparent color hides them with the highlight. On iOS a single selectable text's highlight is UIKit's, drawn from the opaque color as the text's tint. |
| `onTextLayout` | | `(e: { lines: TextLayoutLine[] }) => void` | | The laid-out lines after each layout. |

The Tailwind classes `select-text`, `select-none` and `select-auto` set `userSelect`, `line-clamp-*` sets `numberOfLines`, `text-ellipsis` and `text-clip` set `textOverflow`, and `truncate` is one line cut with an ellipsis. The selection's highlight and handles take the style key
`selectionColor` (`selection:bg-*`), the platform's accent by default. On iOS a single selectable text shows UIKit's
highlight, which UIKit draws from this color as the text's tint.

## Text styles

`TextStyle` adds to the view styles: `color`, `fontSize`, `fontWeight` (`"normal"`, `"bold"` or 100–900), `fontStyle`,
`fontFamily`, `lineHeight`, `letterSpacing`, `textAlign`, `textAlignVertical`, `textTransform`, `textDecorationLine`,
`textDecorationColor`, `textDecorationStyle`, `textDecorationThickness`, `textUnderlineOffset`, `textShadow` (CSS's
`text-shadow`), `fontVariant`, `fontSmoothing`, `writingDirection`, `numberOfLines` and `textOverflow`. In Rust they are `Styled` methods:
`.text_color(..)`, `.text_size(..)` (or `.text_sm()`, `.text_lg()`, …), `.font_weight(FontWeight::SEMIBOLD)`,
`.italic()`, `.font_family(..)`, `.line_height(..)`, `.letter_spacing(..)`, `.text_center()`, `.uppercase()`,
`.underline()`, `.line_through()`, `.tabular_nums()`, `.number_of_lines(..)` and the rest. See the
[style reference](../modules/style-reference.md#textstyle) and [text](../docs/text.md).

The font family is a system family or a font file of the app:

```tsx tabs
import { Text } from "nsh";
import Inter from "./fonts/Inter-Regular.ttf";

<Text style={{ fontFamily: Inter, fontSize: 17 }}>Inter</Text>;
```

```rust tabs
// assets/fonts/Inter-Regular.ttf, shipped by the registry (`registry.assets(assets!())`).
const INTER: FontAsset = asset!("fonts/Inter-Regular.ttf");

text("Inter").font_family(INTER.family).text_size(px(17.0))
```

The font is registered before the first frame. See [fonts](../docs/fonts.md).

## Events

| Event | Rust | Payload | When |
|---|---|---|---|
| `onTextLayout` | | `{ lines: TextLayoutLine[] }` | After each layout of the paragraph. |
| `onPress`, `onLongPress`, … | `.on_press`, `.on_long_press`, … | `PressEvent` (none in Rust) | As on [view](./view.md#events); on a span, presses on its characters. |
| `onLayout` | `.on_layout` | `{ bounds }` | The block's frame changed. |

`TextLayoutLine` is `{ text, x, y, width, height, ascender, descender, capHeight, xHeight }`, in the text's content box:

```tsx
const lines = signal(0);
<Text onTextLayout={(e) => lines.set(e.lines.length)}>{article}</Text>;
```

Rust measures a string before it lays out with `measure_text(..)`.

## Ref methods

None of its own.

## Platform notes

- Selection stays inside one text block (one text and its spans). iOS shows its edit menu (Copy, Select All, Look Up,
  Translate, Share), Android a floating toolbar (Copy, Select all, Share, and the actions of installed apps, such as
  Translate).
- Text decorations other than a solid single line (`double`, `dotted`, `dashed`, `wavy`) are drawn by NSH on iOS.
- iOS texts draw solid backgrounds and outer shadows.
- `fontScale()` from [`nsh`](../modules/nsh.md#device) (`font_scale()` in Rust) reports the current system text
  scale, or the app's own while it sets one (`setFontScale`).
