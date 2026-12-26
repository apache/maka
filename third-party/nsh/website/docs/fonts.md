---
title: Fonts
description: The system font and generic families, fallback lists, shipping .ttf, .otf, .woff and .woff2 files from a Rust crate's assets or TSX imports, registering fonts while the app runs, families with several weights and italics, and fonts in typed styles and Tailwind classes.
order: 80
group: ui
---

# Fonts

Text uses the system font (San Francisco on iOS, Roboto on Android) unless a font family says otherwise (`.font_family(..)` in Rust, `fontFamily` in TSX). A family can be a generic family, a font installed on the device, or a font file you ship with the app.

## System and generic families

| `fontFamily` | Font |
|---|---|
| (none), `"system-ui"`, `"sans-serif"`, `"ui-sans-serif"`, `"-apple-system"` | The system font |
| `"serif"`, `"ui-serif"` | The system serif (New York on iOS, Noto Serif on Android) |
| `"monospace"`, `"ui-monospace"` | The system monospace font (SF Mono on iOS) |
| `"ui-rounded"` | The rounded system font (SF Pro Rounded), iOS only |

The system font honors every weight from 100 to 900. Tailwind's `font-sans`, `font-serif` and `font-mono` map to the first three rows, and `font-sans` and `font-mono` to the theme's fonts when it sets them ([A default font for the app](#a-default-font-for-the-app)).

A family installed on the device can be named directly (`"Georgia"`, `"Avenir Next"` on iOS). Installed fonts differ between platforms and versions, so ship the fonts your design depends on. On iOS, a family that does not exist falls back to the system font with a warning in the log (`font family 'X' is not available`); name a list to choose what comes instead ([Fallback lists](#fallback-lists)).

## Shipping a font

A Rust crate ships the files of its `assets/` directory: `registry.assets(assets!())` in its `#[native_module]` function ships them all, and `asset!("fonts/Pacifico-Regular.ttf")` is a `FontAsset` whose `family` is the font's family name, read from the file when the crate compiles. In TSX, import a `.ttf`, `.otf`, `.woff` or `.woff2` file: the import evaluates to the font's family name. Either way the font is registered before the first frame, so it is ready when text first renders. WOFF and WOFF2 files are compressed TrueType or OpenType fonts (a WOFF2 file is often half its TrueType's size, which the app's package and the web's downloads save): NSH reads them as the fonts they hold, on every platform:

```tsx tabs
import { Text } from "nsh";
import Pacifico from "./fonts/Pacifico-Regular.ttf";

<Text style={{ fontFamily: Pacifico, fontSize: 30 }}>Custom fonts</Text>
```

```rust tabs
use nsh_core::{element::FontAsset, prelude::*};

const PACIFICO: FontAsset = asset!("fonts/Pacifico-Regular.ttf");

#[native_module("app/native")]
fn native(registry: &mut Registry) {
    registry.assets(assets!());
}

text("Custom fonts").font_family(PACIFICO.family).text_size(px(30.0))
```

`PACIFICO.family` and the TSX import `Pacifico` are the string `"Pacifico"`: the family name stored in the font file (its typographic family name, or else its family name), not the file name. Using the asset's value instead of writing the name by hand keeps the two in sync; a missing or broken file fails the Rust build, and an imported file is sure to be bundled.

The files ship with the app like any other [asset](./images-and-assets.md). Fonts are registered for the app's process only; they are not installed on the device.

> [!WARNING]
> In TSX, an import whose value is never used is removed by TypeScript's import elision, and with it the font. If you only refer to a family by its name (for example in the Tailwind theme), import the file for its side effect: `import "./fonts/Inter-Bold.ttf";`. A Rust crate ships every file of `assets/` through `assets!()`.

## Fallback lists

`fontFamily` takes a list, as CSS does: families separated by commas, most preferred first, a name with spaces quoted or not (`"Brand, 'Noto Sans SC', sans-serif"`), a quoted name keeping its commas (`'ACME, Inc'`). Text is set in the first family the platform has, and a character that family lacks (another script, a symbol) comes from the next family in the list that has it, then from the system's fallback fonts. A list lets a brand font that covers Latin only show Chinese in a matching font, or name a font the app downloads with a system font to show until it arrives:

```tsx tabs
<Text style={{ fontFamily: "Brand, 'Noto Sans SC', sans-serif" }}>Brand 品牌</Text>
```

```rust tabs
text("Brand 品牌").font_family("Brand, 'Noto Sans SC', sans-serif")
```

Each platform keeps the list's order with its own font machinery: a cascade list on iOS and macOS, a font fallback on Windows (one per paragraph: its first style's list), a Pango family list on Linux, the browser's on the web, GPUI's fallbacks. On Android, text is set in the first family it has; when that one is a font the app registers, the registered fonts after it in the list are its fallbacks (Android 10 and later).

## Registering a font while the app runs

A font that is not known when the app ships (one a user picks from a catalog, one a server sends with a document, one the app makes) is registered while the app runs: `register_font(data)` in Rust, `registerFont(source)` in TSX. It takes TrueType, OpenType, WOFF or WOFF2 data (in TSX a `Uint8Array`, or the URL of the file: one of the app's, `asset:/...`, or one on the network, read as `fetch` reads it, so the `network` capability applies) and resolves to the font's family name (in TSX as `{ family }`). Text that names the family is laid out with it from then on, and text shown before the font arrived is laid out again:

```tsx tabs
import { registerFont, signal, Text } from "nsh";

const family = signal("");
registerFont("https://fonts.example.com/Brand.woff2").then((font) => family.set(font.family));

<Text style={{ fontFamily: family() }}>Branded</Text>
```

```rust tabs
use nsh_core::prelude::*;

let family = signal(String::new());
spawn(async move {
    let Ok(response) = fetch("https://fonts.example.com/Brand.woff2").await else { return };
    if let Ok(name) = register_font(response.body).await {
        family.set(name);
    }
});
text("Branded").font_family(move || family.get())
```

`registerFont` rejects with an `Error` when the URL does not load or the data is no font, its `code` `"ERR_ACCESS_DENIED"` when the `network` capability does not grant the URL or a redirect of it; Rust's `register_font` resolves to the reason. Registering the same font again is harmless. Like an imported font, a registered one is the app's alone and is not installed on the device.

## Weights and italics

A family usually comes as several files, one per weight and style. Ship each one (put them in `assets/` in Rust, import each in TSX); they register under the same family name, and the weight and style choose the face:

```tsx tabs
import { Text } from "nsh";
import Inter from "./fonts/Inter-Regular.ttf";
import "./fonts/Inter-Medium.ttf";
import "./fonts/Inter-Bold.ttf";
import "./fonts/Inter-Italic.ttf";

const body = { fontFamily: Inter, fontSize: 16 } as const;

<Text style={body}>
  Regular, <Text style={{ fontWeight: "500" }}>medium</Text>, <Text style={{ fontWeight: "bold" }}>bold</Text> and{" "}
  <Text style={{ fontStyle: "italic" }}>italic</Text>.
</Text>
```

```rust tabs
// assets/fonts: Inter-Regular.ttf, Inter-Medium.ttf, Inter-Bold.ttf, Inter-Italic.ttf
const INTER: FontAsset = asset!("fonts/Inter-Regular.ttf");

text("Regular, ")
    .font_family(INTER.family)
    .text_size(px(16.0))
    .child(text("medium").font_weight(FontWeight::MEDIUM))
    .child(", ")
    .child(text("bold").font_weight(FontWeight::BOLD))
    .child(" and ")
    .child(text("italic").italic())
    .child(".")
```

When no registered face has the exact weight asked for, the nearest one is used. Italic text in a family without an italic face, such as the CJK system fonts or a family shipped without its italic files, is its upright face slanted, as browsers draw it, on iOS and Android alike. The platforms differ when a weight is missing:

| | iOS | Android |
|---|---|---|
| Weight without a face | The nearest registered face | The nearest face, with Android's synthetic bold where it applies |

Ship the faces you use to get the same result on both.

## Fonts in typed styles and Tailwind classes

In Rust, `.font_family(..)` takes the asset's family wherever a style goes, and the weight methods (`.font_weight(FontWeight::SEMIBOLD)`) select faces. For classes, name your families in the Tailwind theme in `nsh.json` to use them as `font-*` classes:

```json
{
  "tailwind": {
    "fontFamily": { "display": "Pacifico", "body": "Inter" }
  }
}
```

```tsx tabs
import { Text } from "nsh";
import "./fonts/Pacifico-Regular.ttf";
import "./fonts/Inter-Regular.ttf";
import "./fonts/Inter-Bold.ttf";

<Text class="font-display text-3xl text-violet-600">Custom fonts</Text>
<Text class="font-body font-bold">Bold Inter</Text>
```

```rust tabs
use nsh_core::element::palette::VIOLET;

text("Custom fonts").font_family(PACIFICO.family).text_3xl().text_color(VIOLET.shade(600))
text("Bold Inter").font_family(INTER.family).font_weight(FontWeight::BOLD)
```

An arbitrary family works without a theme entry: `font-[Pacifico]`. Weight classes (`font-light`, `font-semibold`, `font-bold`, ...) select faces as `fontWeight` does. Text styles on a view pass down to the texts inside it, so `.font_family(INTER.family)` on a view, or `<View class="font-body">`, sets the family for a whole screen.

## Fonts the embedding app registers

An embedding app can register the same files itself, once, for every bundle it loads: `NshView.registerFont` on Android and `NshAppView.registerFont` on iOS take the file's bytes. The app then sets `fontFamily` to the family name in the file (the name an import of that file would evaluate to) and does not import it, so the file is not packed into each bundle. A font registered before a load is in that app's first frame.

## A default font for the app

The theme's `font-sans` is the app's font: every text that sets no family of its own is drawn with it, in Rust components and TSX alike, as a web page is with Tailwind's `--font-sans`. `font-mono` is the monospaced font, of the `font-mono` class and of code in `TextView`. Set them in the app's theme (`"theme"` in `nsh.json`, [Rust](./rust.md#theme)) and ship the font files as above:

```json
{
  "cssVars": {
    "theme": {
      "font-sans": "Inter, sans-serif",
      "font-mono": "JetBrains Mono, monospace"
    }
  }
}
```

The full fallback list is preserved, just like `fontFamily` ([Fallback lists](#fallback-lists)); a list that names only generic sans/serif families (`system-ui`, `sans-serif`, `serif`) leaves the font to the system. The font can also be set on a container: the texts inside inherit it.

```tsx tabs
import { mount, View } from "nsh";
import { Window } from "nsh/desktop";

mount(() => (
  <Window id="main">
    <View class="flex-1 font-body">
      <App />
    </View>
  </Window>
));
```

```rust tabs
use nsh_core::{element::desktop::window, prelude::*};

#[component]
pub fn Root() -> impl IntoElement {
    window()
        .id("main")
        .content(view().flex_1().font_family(INTER.family).child(app()))
}
```

## Font features

`fontVariant` turns on OpenType features of the font: `"tabular-nums"`, `"proportional-nums"`, `"lining-nums"`, `"oldstyle-nums"` and `"small-caps"` (`.tabular_nums()`, `.small_caps()`, ... in Rust; [Text](./text.md#text-styles)). The font has to contain them; support varies by font.

Prefer `fontVariant` and its classes (such as `tabular-nums`) for features they already cover. Use `fontFeatureSettings` to select individual OpenType features, including stylistic sets and ligatures:

```tsx
<Text style={{ fontFeatureSettings: '"liga" off, "ss01" 2' }}>Office</Text>
```

In Rust, `font_feature_settings` takes the same text (or a `FontFeatureSettings`, built from tags and numbers):

```rust
text("Office").font_feature_settings("'liga' off, 'ss01' 2")
```

Tailwind: `font-features-['liga'_off,'ss01'_2]` or `font-features-[normal]`.

- Tags are exactly four ASCII letters, digits or underscores (`[A-Za-z0-9_]{4}`), enclosed in single or double quotes. CSS string escapes are accepted.
- A missing value or `on` means 1; `off` means 0. Numeric values range from 0 to 2,147,483,647.
- CSS comments are not supported. Both the input and the normalized CSS value must fit within 1,024 bytes (the Rust constructor checks the normalized value too). Repeated tags use the last value. Invalid or oversized settings are rejected.
- Settings inherit through the text tree. `normal` clears inherited explicit settings, but does not clear `fontVariant`. Explicit tags override matching variant tags; other variant tags remain in effect.
- NSH retains each distinct setting for the lifetime of the process. Reuse a small set of settings rather than generating new combinations continuously.
- For frequently changing numbers, prefer `tabular-nums` where possible. On the web, explicit feature settings require measuring whole strings rather than reusing individual digit and pair widths.

NSH supports these settings on macOS, iOS, Android, Linux, Windows, GPUI and web; terminals ignore them. The actual glyphs and metrics depend on the font and shaping engine. The tag syntax is restricted to the forms understood by native feature-string parsers. Browser and native shaping may differ, including for fallback fonts.

On macOS and iOS, nonzero `letterSpacing` takes precedence over `"kern" 0` when laying out text.
On Windows, `fontFeatureSettings` applies to text and input placeholders, but not to the editable text of native RichEdit inputs.

## Variable fonts

`fontWeight` sets the weight axis (`wght`) of a variable font. `fontVariationSettings` sets its other axes, written as in CSS: width (`wdth`), optical size (`opsz`), grade (`GRAD`), or an axis of the font's own.

```tsx tabs
<Text style={{ fontFamily: RobotoFlex, fontVariationSettings: "'GRAD' 150, 'wdth' 75" }}>Selected</Text>
```

```rust tabs
text("Selected")
    .font_family(ROBOTO_FLEX.family)
    .font_variation_settings("'GRAD' 150, 'wdth' 75")
```

Tailwind: `[font-variation-settings:'GRAD'_150,'wdth'_75]`. A higher grade thickens the strokes and keeps every character's width, so a hovered or selected row stands out without moving its text:

```tsx
<View class="group">
  <Text class="group-hover:[font-variation-settings:'GRAD'_150]">Inbox</Text>
</View>
```

- Values are numbers, and a value outside the axis's range is the nearest end of it. An axis the font does not have does nothing; the font's documentation lists the ones it has.
- Settings inherit through the text tree. A new value replaces the inherited one as a whole; `normal` clears it.
- A `wght` in it wins over `fontWeight`.
- Changes apply at once: [transitions](./animation.md) do not animate them.
- NSH retains each distinct setting for the lifetime of the process, as it does font features.

NSH supports them on macOS, iOS, Android, Linux, Windows and web; GPUI and terminals ignore them. On Windows they apply to text and input placeholders, but not to the editable text of inputs.

## Related

- [Text](./text.md): text styles, sizes and the system text size setting.
- [Tailwind](./tailwind.md#theme): the theme keys.
- [Images and assets](./images-and-assets.md): how the app's files are shipped.
