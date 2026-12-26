---
title: Text
description: Showing text with the text element in TSX and Rust - nested spans and links, inline views, fonts and decorations, truncation, system text size, selection and onTextLayout.
order: 60
group: ui
---

# Text

All text is shown by text elements: `text(..)` in Rust, `<Text>` in TSX. A text element is one paragraph, typeset by the platform's text engine (CoreText on Apple platforms, `StaticLayout` on Android) on the engine thread when it is laid out, and only drawn on the main thread. Nested text elements are spans of the same paragraph, not separate views.

```tsx tabs
<Text style={{ fontSize: 16, lineHeight: 24, color: "#1f2328" }}>
  By continuing you agree to the{" "}
  <Text style={{ color: "#0969da", textDecorationLine: "underline" }} onPress={openTerms}>
    Terms of service
  </Text>
  .
</Text>
```

```rust tabs
text("By continuing you agree to the ")
    .text_size(px(16.0))
    .line_height(px(24.0))
    .text_color(rgb(0x1f2328))
    .child(
        text("Terms of service")
            .text_color(rgb(0x0969da))
            .underline()
            .on_press(open_terms),
    )
    .child(".")
```

> [!IMPORTANT]
> Strings are displayed by text elements. In TSX, a string placed directly in a `<View>` is not shown: wrap it in `<Text>`.

The element itself is documented on [text](../elements/text.md); this page is about using it.

## Strings and whitespace

In Rust, a text's content is a string, shown as written: `\n` breaks the line. Content that reads signals is a closure, and the text updates when they change. In TSX, JSX text follows the same rules as in React: each line is trimmed, lines that are only whitespace are dropped, and the remaining lines are joined with a single space. Whitespace within one line is kept, so `{first} {last}` keeps its space. Use `{" "}` for a space at the start or end of a line, and `{"\n"}` for a line break:

```tsx tabs
<Text>
  Hello,
  {name()}!{"\n"}
  Welcome back.
</Text>
```

```rust tabs
text(move || format!("Hello, {}!\nWelcome back.", name.get()))
```

Expressions in text follow what they read: `text(move || format!("{} items", count.get()))` and `<Text>{count()} items</Text>` update when `count` changes.

## Spans and inheritance

A text inside a text is a span. It inherits the text style of its parent and overrides what it sets:

```tsx tabs
<Text style={{ fontSize: 17, color: "#1f2328" }}>
  <Text style={{ fontWeight: "300" }}>Light </Text>
  <Text style={{ fontWeight: "700" }}>Bold </Text>
  <Text style={{ fontStyle: "italic" }}>Italic </Text>
  <Text style={{ letterSpacing: 4 }}>Spaced</Text>
</Text>
```

```rust tabs
text("")
    .text_size(px(17.0))
    .text_color(rgb(0x1f2328))
    .child(text("Light ").font_weight(FontWeight::LIGHT))
    .child(text("Bold ").font_weight(FontWeight::BOLD))
    .child(text("Italic ").italic())
    .child(text("Spaced").letter_spacing(px(4.0)))
```

Text styles also pass down from views, as in CSS: `view().text_color(white()).text_sm()` in Rust and `<View class="text-white text-sm">` in TSX style the text and input elements inside them.

### Links

A span with a press handler (`.on_press(..)` or `.on_long_press(..)`; `onPress` or `onLongPress`) is a link: a press on its characters goes to the span, a press elsewhere to the paragraph. Links in nested spans work too.

```tsx tabs
<Text onPress={() => log("the sentence")}>
  Read the <Text style={{ color: "#0969da" }} onPress={() => open(termsUrl)}>terms</Text> first.
</Text>
```

```rust tabs
text("Read the ")
    .on_press(move || tapped.set("the sentence"))
    .child(text("terms").text_color(rgb(0x0969da)).on_press(move || tapped.set("terms")))
    .child(" first.")
```

### Backgrounds of spans

A span's background color and corner radius paint a box behind its characters on each line it reaches, as tall as
its font; the text lays out the same and copies whole, so inline code is a span
([Text element](../elements/text.md#span-backgrounds)):

```tsx tabs
<Text>
  Run <Text style={{ fontFamily: "ui-monospace", backgroundColor: "#eff1f3", borderRadius: 4, paddingHorizontal: 4 }}>npm test</Text> first.
</Text>
```

```rust tabs
text("Run ")
    .child(text("npm test").font_family("ui-monospace").bg(rgb(0xeff1f3)).rounded(px(4.0)).px(px(4.0)))
    .child(" first.")
```

Horizontal padding on a span takes room in its line at the span's two ends, and its background covers it, as a CSS
inline box's does; the padding wraps with the span's text, so a line never starts or ends with a padded span's padding
alone. Vertical padding grows its background above and below the text, leaving the line's height as it
is, and borders leave a span as it is. A relative `fontSize` keeps the span in
proportion to its paragraph wherever it is used:

```tsx
<Text style={{ fontSize: 16 }}>
  Run <Text style={{ fontSize: "0.875em", backgroundColor: "#eff1f3", borderRadius: 4, paddingHorizontal: 3 }}>npm test</Text> first.
</Text>
```

### Hidden spans

`visibility: "hidden"` on a span hides its characters where they stand: the text lays out as when they show, nothing
of them (or of views and images inside it) is drawn, and copies and screen readers leave them out. Showing the span
again draws it without moving anything, so a paragraph that is still being written can reveal its last words one at a time
([Text element](../elements/text.md#hidden-spans)):

```tsx tabs
<Text>
  Loading <Text style={{ visibility: "hidden" }}>the next words</Text>
</Text>
```

```rust tabs
text("Loading ").child(text("the next words").invisible())
```

### Views and images inside text

Any element other than a text inside a text is laid out inline, on the baseline, and wraps with the words. It can take presses of its own:

```tsx tabs
<Text style={{ fontSize: 16, lineHeight: 26 }}>
  Made with <Image src={logo} style={{ width: 18, height: 18 }} /> nsh. Status{" "}
  <View style={{ backgroundColor: "#1a7f37", borderRadius: 9, paddingHorizontal: 7, height: 18, justifyContent: "center" }}>
    <Text style={{ color: "#ffffff", fontSize: 11, fontWeight: "700" }}>LIVE</Text>
  </View>
</Text>
```

```rust tabs
text("Made with ")
    .text_size(px(16.0))
    .line_height(px(26.0))
    .child(image(LOGO).size(px(18.0)))
    .child(" nsh. Status ")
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

Inline elements cut off by `numberOfLines` or an ellipsis are hidden; copying the text leaves them out, except an
element with a `copyText` (`.copy_text(..)`), whose text the copy gives in its place (an inline formula's `$x^2$`). Text inside an
inline element takes the color of the text around it, as CSS's `color` reaches an inline block, unless it sets its own
(the `LIVE` badge above does); its font and line height stay its own.

An inline element is laid out in the width of the text's content box, as CSS lays out an `inline-block`: a
percentage width (`width: "100%"`) is a share of that width, content wider than it wraps (a card holding a long
sentence), and an element narrower than it keeps its own size. When the text changes width, the elements inside it
are laid out again in the new one.

The style key `verticalAlign` places an inline element in its line, as CSS's `vertical-align` places an image:
`"baseline"` (the default) stands its bottom on the baseline, `"text-top"` and `"text-bottom"` put its top or bottom
at the top or bottom of the text's font, and `"middle"` centers it half the font's x height above the baseline. The
line grows to hold the element wherever it reaches past the font, also with a fixed `lineHeight`. An icon at the start of a paragraph that should
line up with the text's bottom, as Android's `ImageSpan` draws it, takes `"text-bottom"`. The classes are
`align-baseline`, `align-text-top`, `align-text-bottom` and `align-middle`; in Rust `.align_text_bottom()` and the
others of the same names.

`"super"` and `"sub"` raise or lower the baseline itself, as CSS's `vertical-align` does for `<sup>` and `<sub>`: on
a nested `<Text>` they move its characters (a third or a fifth of the surrounding font size, and a point), and a
length moves them that far (`verticalAlign: 4`, `"0.25rem"`, a negative one lowers them; a percentage is of the
span's line height). The line grows to hold the moved characters. The classes are `align-super`, `align-sub` and
`align-[4px]`; in Rust `.align_super()` and `.align_sub()`. On an inline view or image they
raise or lower the baseline it stands on. They are drawn on macOS, iOS, Windows, Android and the web; Linux and GPUI
lay shifted characters on the baseline for now, and move inline views.

```tsx
<Text style={{ fontSize: 16 }}>
  E = mc<Text style={{ fontSize: "0.75em", verticalAlign: "super" }}>2</Text>, H<Text style={{ fontSize: "0.75em", verticalAlign: "sub" }}>2</Text>O
</Text>
```

```tsx
<Text style={{ fontSize: 16 }}>
  <Image src={badge} style={{ width: 16, height: 16, verticalAlign: "text-bottom" }} /> Verified seller
</Text>
```

On the baseline, a view that holds text stands on the line by the baseline of its first line of text, as CSS
places an `inline-block` or `inline-flex` box: a chip, a tag or a mention in a sentence has its label on the line of
the words around it, whatever its padding and font size, and the line reserves what the view has above and below that
baseline. A view without text (an image, a colored box) stands on its bottom edge, as an image does.

```tsx
<Text style={{ fontSize: 15, lineHeight: 24 }}>
  Bought more{" "}
  <View style={{ flexDirection: "row", paddingHorizontal: 6, paddingVertical: 2, borderRadius: 4 }}>
    <Text style={{ fontSize: 13 }}>NVDA</Text>
  </View>{" "}
  today
</Text>
```

## Text styles

| Property | Values | Rust |
|---|---|---|
| `color` | A [color](./styling.md#colors). Default black | `.text_color(..)` |
| `fontSize` | Points. Default 14. Or relative to the inherited size, as CSS's `em` and percentages: `"0.875em"`, `"87.5%"` | `.text_size(px(..))`, `.text_size(relative(0.875))`, `.text_sm()`, `.text_lg()`, ... |
| `fontWeight` | `"normal"` (400), `"bold"` (700), or `100`–`900` (number or string) | `.font_weight(FontWeight::BOLD)` |
| `fontStyle` | `"normal"`, `"italic"`: a family without an italic face slants, color emoji stay upright | `.italic()` |
| `fontFamily` | A system family, a generic family, or an [imported font](./fonts.md) | `.font_family(..)` |
| `lineHeight` | Points | `.line_height(px(..))` |
| `letterSpacing` | Points | `.letter_spacing(px(..))` |
| `textAlign` | `"auto"`, `"left"`, `"center"`, `"right"`, `"justify"`, `"start"`, `"end"`: `left` and `right` keep their sides right to left, `start` and `end` follow the direction | `.text_left()`, `.text_center()`, `.text_right()`, `.text_justify()` |
| `textIndent` | Points, or `em` of the font size (`"2em"`): how far the first line of every paragraph starts in from the leading edge; a negative value is 0 (the first line does not hang into the margin) | `.text_indent(px(..))` |
| `textAlignVertical` | `"auto"`, `"top"`, `"center"`, `"bottom"`: where text shorter than its box sits | |
| `textTransform` | `"none"`, `"uppercase"`, `"lowercase"`, `"capitalize"` | `.normal_case()`, `.uppercase()`, `.lowercase()`, `.capitalize()` |
| `textDecorationLine` | `"none"`, `"underline"`, `"line-through"`, `"underline line-through"` | `.no_underline()`, `.underline()`, `.line_through()` |
| `textDecorationColor`, `textDecorationStyle` | Color; `"solid"`, `"double"`, `"dotted"`, `"dashed"`, `"wavy"` | `.text_decoration_color(..)`, `.text_decoration_wavy()`, ... |
| `textDecorationThickness`, `textUnderlineOffset` | Points, or `"auto"` (thickness also `"from-font"`) | `.text_decoration_thickness(px(..))`, `.underline_offset(px(..))` |
| `textShadow` | CSS's `text-shadow`, a shadow behind the glyphs: `"2px 2px 4px rgb(0 0 0 / 0.6)"` (offsets, blur, color), or its layers as numbers, `[{ x: 2, y: 2, blur: 4, color: "#00000099" }]`; several layers draw as the widest | `.text_shadow([TextShadow { .. }])`, `.text_shadow_sm()`, ..., `.text_shadow_color(..)` |
| `fontVariant` | OpenType features: `["tabular-nums"]`, `"small-caps"`, `"oldstyle-nums"`, `"lining-nums"`, `"proportional-nums"` | `.tabular_nums()`, `.small_caps()`, `.oldstyle_nums()`, `.lining_nums()`, `.proportional_nums()` |
| `fontFeatureSettings`, `fontVariationSettings` | CSS text: OpenType features by tag (`"'liga' off"`), and the axes of a variable font (`"'GRAD' 150, 'wdth' 75"`); see [Fonts](./fonts.md#variable-fonts) | `.font_feature_settings(..)`, `.font_variation_settings(..)` |
| `writingDirection` | `"auto"`, `"ltr"`, `"rtl"`: the base direction of the paragraph | `.writing_direction(WritingDirection::Rtl)` |
| `fontSmoothing` | Inherited glyph rendering. The default is `"auto"`, which uses platform rendering. Choose `"antialiased"` for lighter grayscale rendering on macOS. | `.font_smoothing(FontSmoothing::Antialiased)` |

The browser setting takes effect on macOS. Web text and `<Input>` follow CSS inheritance when unset. Set `"auto"` (or the `subpixel-antialiased` class) to reset an inherited value. The native macOS `<Input>` uses AppKit's font rendering.

A text element is also a view: it takes backgrounds, borders, corners, padding and the other [view styles](./styling.md).

```tsx tabs
<Text style={{ fontSize: 18, fontVariant: ["tabular-nums"] }}>{price().toFixed(2)}</Text>
<Text style={{ textDecorationLine: "underline", textDecorationStyle: "wavy", textDecorationColor: "#cf222e" }}>Typo</Text>
<Text style={{ fontSize: 26, fontWeight: "800", color: "#ffffff", textShadow: "2px 2px 4px rgba(0,0,0,0.6)" }}>
  Shadow
</Text>
```

```rust tabs
text(move || format!("{:.2}", price.get())).text_size(px(18.0)).tabular_nums()
text("Typo").underline().text_decoration_wavy().text_decoration_color(rgb(0xcf222e))
text("Shadow")
    .text_size(px(26.0))
    .font_weight(FontWeight::EXTRA_BOLD)
    .text_color(white())
    .text_shadow([TextShadow {
        offset_x: px(2.0),
        offset_y: px(2.0),
        radius: px(4.0),
        color: rgba(0x00000099).into(),
    }])
```

`tabular-nums` gives every digit the same width, which keeps counters and prices from jittering as they change.

## Truncation

```tsx tabs
<Text style={{ numberOfLines: 2 }}>{longDescription}</Text>
<Text style={{ numberOfLines: 1, textOverflow: "ellipsis-middle" }}>{filePath}</Text>
```

```rust tabs
text(long_description).number_of_lines(2)
text(file_path).number_of_lines(1).text_overflow(EllipsizeMode::Middle)
```

| Style key / prop | Rust | Description |
|---|---|---|
| `numberOfLines` (style) | `.number_of_lines(n)` | The most lines shown; `0` (default) shows them all |
| `textOverflow` (style) | `.text_overflow(EllipsizeMode::Middle)` | How text that does not fit is cut: an ellipsis at the end (`"ellipsis"`, default; it follows the last word or character shown, never a space), at the start (`"ellipsis-start"`) or in the middle (`"ellipsis-middle"`), or `"clip"` |
| `adjustsFontSizeToFit` | `.shrink_to_fit(min_scale)` | Shrink the font until the text fits its lines and box |
| `minimumFontScale` | | How far `adjustsFontSizeToFit` may shrink (0–1) |

```tsx tabs
<Text adjustsFontSizeToFit minimumFontScale={0.5} style={{ numberOfLines: 1, fontSize: 48, width: 200 }}>
  {total()}
</Text>
```

```rust tabs
text(move || total.get())
    .number_of_lines(1)
    .shrink_to_fit(0.5)
    .text_size(px(48.0))
    .w(px(200.0))
```

The Tailwind classes `line-clamp-*`, `text-ellipsis` and `text-clip` set the same keys, and `truncate` (`.truncate()`) is one line cut with an ellipsis; as style keys they also take state styles and variants.

On the desktops and in desktop browsers, a text that is cut shows all of itself in a hint while the pointer rests on it, and a text that fits shows none. There is nothing to add or to work out: AppKit's expansion tooltips do the same. The hint has the theme's popover look. A [`tooltip`](../elements/tooltip.md) on the text or on an element around it shows instead, as does a link's destination, and a text with `textOverflow: "clip"` shows none.

A text whose width comes from its content (absolutely positioned, or aligned to a side of a column rather than stretched across it) is never narrower than its longest word, as on the web: given less room, its words stay whole and the text takes the width of the longest. A text given its width (a width, a maximum width, or the width of a column it stretches across) keeps that width, and a word longer than it breaks between characters.

`whitespace-nowrap` (`.whitespace_nowrap()`) keeps a text on one line; with `overflow-hidden text-ellipsis` that line ends in an ellipsis, as with `truncate`. `text-pretty` (`.text_pretty()`) wraps without leaving a word or two alone on the last line: a last line shorter than a quarter of the box takes words from the lines above, without adding a line. With `line-clamp-*` it does the same while the text fits within the clamp, and leaves a text cut at the clamp as it is. `whitespace-normal` (`.whitespace_normal()`) wraps as usual. Set on a view, they reach the texts inside it, as CSS's `white-space` does:

```tsx tabs
<Text class="text-pretty">{description}</Text>
```

```rust tabs
text(description).text_pretty()
```

## System text size

Text follows the user's text size setting (Dynamic Type on iOS, font size on Android) by default.

| Prop | Rust | Description |
|---|---|---|
| `allowFontScaling` | `.allow_font_scaling(false)` | `false` keeps the size fixed. Default `true` |
| `maxFontSizeMultiplier` | `.max_font_size_multiplier(1.5)` | The largest scale applied, e.g. `1.5`. `0` is no limit |

`font_scale()` in Rust and `fontScale()` from [`nsh`](../modules/nsh.md#device) in TSX are the current scale, and change when the user changes the setting. An app sets a text size of its own with `set_font_scale` (`setFontScale`) ([Text size](./device-and-environment.md#text-size)). Inputs take `allowFontScaling` and `maxFontSizeMultiplier` too.

```tsx tabs
<Text maxFontSizeMultiplier={1.3} style={{ fontSize: 13 }}>Tab label</Text>
```

```rust tabs
text("Tab label").max_font_size_multiplier(1.3).text_size(px(13.0))
```

Prefer limiting the scale over turning it off: large text is an accessibility setting people rely on.

On Android 12 and newer, text, inputs and canvases also follow the system's bold text setting: each weight is drawn as much heavier as in the system's own text views. A heavier text can be wider, so leave it room to wrap.

## Selection

The style key `userSelect: "text"` (`.select_text()`, the class `select-text`) lets the user select and copy the text, as in the system's own text views: a long press selects the word under the finger, the handles move the selection's ends, and the edit menu offers Copy and Select All (iOS adds Look Up, Translate and Share; Android Share). A selection stays inside one text block. The style key `selectionColor` (`.selection_color(..)`, `selection:bg-*`) colors the highlight and the handles. An opaque color is a tint, which the highlight draws at the opacity of the system's own; a color with an alpha of its own is the highlight as written (`selection:bg-primary/20`). `userSelect` set on a view reaches the texts inside it that set none.

In desktop browsers text is selectable by default, as on a web page, except inside interactive elements (views with press or touch handlers, such as buttons and pressable rows); `userSelect: "none"` (`.select_none()`, the class `select-none`) keeps a text unselectable there. Phone and tablet browsers follow the native rule.

```tsx tabs
<Text style={{ userSelect: "text", selectionColor: "#7c3aed" }}>{orderNumber}</Text>
```

```rust tabs
text(order_number).select_text().selection_color(rgb(0x7c3aed))
```

To copy from code (a Copy button), use `set_clipboard_text(..)` in Rust or [`Clipboard`](../modules/nsh.md#clipboard) in TSX.

In the terminal host, drag across a selectable view or Text to select whole graphemes; a double click selects a word and a triple click its paragraph, and dragging on from either extends the selection by words or paragraphs.
Selected Cells use reversed colors. Copy with Ctrl+C, Ctrl+Shift+C, Ctrl+Insert, Alt+W or Cmd+C; the host sends the
text through OSC 52 to the terminal clipboard. Shift+click extends the selection, Ctrl+A / Cmd+A selects the area,
and Esc or any other key clears it. With nothing selected, Ctrl+C quits the terminal host.

## onTextLayout

`onTextLayout` (the `TextLayout` event in Rust) reports the laid-out lines after each layout, in the text's content box:

```tsx tabs
<Text
  onTextLayout={(e) => {
    lines.set(e.lines.length);
    console.log(e.lines.map((l) => `${l.text} (${l.bounds.size.width.toFixed(0)}pt)`));
  }}
>
  {body()}
</Text>
```

```rust tabs
text(move || body.get()).on(EventKind::TextLayout, move |e: &EventPayload| {
    if let EventPayload::TextLayout(laid_out) = e {
        lines.set(laid_out.len());
    }
})
```

Each line has `text`, `x`, `y`, `width`, `height`, `ascender`, `descender`, `capHeight` and `xHeight` (`cap_height` and `x_height` in Rust). Use it to align other content with a baseline or to follow how many lines a text takes. `text` holds the source characters of the line, also those an ellipsis stands for; a cut text [shows them itself](#truncation).

## Accessibility

A text element is read by screen readers as its content. Give a role to text that acts as a heading (`.role(AccessibilityRole::Header)`, `role="header"`) and to links (`AccessibilityRole::Link`, `role="link"`). See [Accessibility](./accessibility.md).

## Related

- [Fonts](./fonts.md): custom fonts and weights.
- [text element](../elements/text.md): every prop.
- [Forms and keyboard](./forms-and-keyboard.md): text input.
