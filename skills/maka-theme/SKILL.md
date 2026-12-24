---
name: maka-theme
description: Make a theme (colors, contrast, button color, corners, button shape, lines, depth, shadow, font) for the Maka app from what the person describes, or change one, as a maka-theme block they can apply. Use when the person asks for a theme, a color scheme, a look, a palette, dark or light colors, or how Maka looks.
license: Apache-2.0
---

# Maka theme

A theme is drawn by the person's own device. You cannot apply it. Write it in your reply as one
code block fenced with ```maka-theme; the conversation shows the block as a card with a preview
in light and dark and an Apply button. The card also tells the person how to undo it and where to
fine-tune it.

Once applied, the theme stays on that device, in every conversation, until the person changes it;
nothing else keeps it. A device has one current theme. To keep others, the person keeps their
blocks in the conversation or copies a theme from the theme settings page.

Never say you applied or changed the theme. Tell the person to press Apply on the card.

The presets are part of Maka. Do not offer to add a theme as a preset, or to change Maka's code,
settings or stored files to keep or apply a theme.

## The block

The block holds one JSON object, with no comments:

```maka-theme
{
  "name": "Late-night café",
  "base": "paper",
  "cssVars": {
    "light": { "background": "#f3ebe0", "foreground": "#2b211b", "primary": "#9a4a2a" },
    "dark": { "background": "#1c1714", "foreground": "#eadfd3", "primary": "#d08a5c" },
    "theme": { "radius": 10, "depth": "lifted" }
  }
}
```

- `name`: what the theme is called, up to 40 characters, in the person's language.
- `base` is the preset nearest in spirit. Always write the three main colors for each appearance.
  Include other values where they differ from the defaults described below.
- `cssVars.light` and `cssVars.dark`: colors as `#rrggbb`. Write both, even for a theme described
  as dark ("late night") or light: the device shows whichever its appearance is.
- `cssVars.theme`: font and shape.

Values that are not valid are left out, and the card says so. Keep to the names and ranges below.

## Presets

| `base` | Character |
| --- | --- |
| `default` | Cool, nearly colorless neutrals with ink actions and a blue accent, rounded controls |
| `mono` | Black and white, no accent color, flat |
| `paper` | Warm paper, red ink, serif, slightly spaced letters, flat, rounded controls |
| `morandi` | Muted gray-green, lifted, round corners |
| `terminal` | Retro amber and green, monospace, square, green glow |
| `blueprint` | Blue paper, monospace, flat, rounded controls |
| `bauhaus` | Off-white, black lines 2 pt, red or yellow accent on its buttons, geometric font, square, flat |
| `brutalist` | Cream, black lines 2 pt, yellow accent on its buttons, hard offset shadow, rounded controls |
| `contrast` | High contrast: black and white, strong lines, a blue accent |

## Colors

| Name | What it colors | Rule |
| --- | --- | --- |
| `background` | The conversation and panels | |
| `foreground` | Text | Contrast at least 4.5:1 against `background` |
| `primary` | Accent: links, selection, focus, switches | Text on it is black or white, chosen for it; primary buttons use `foreground` |
| `card` | Sidebar and cards (optional) | One small step lighter or darker than `background` |
| `border` | Lines (optional) | Low contrast against `background` |
| `muted-foreground` | Secondary text (optional) | Contrast at least 4.5:1 against `background` |
| `shadow-color` | The shadow (optional) | On a dark background, near black or a dark gray, never a light or bright color |

When any main color changes in an appearance, the app derives omitted optional colors from the new
palette and uses black for the shadow. An appearance with the preset's main colors inherits its
optional colors. Use `null` for an optional color to use its derived value or a black shadow.

## Font and shape

| Name | Range | App default |
| --- | --- | --- |
| `font-sans` | One of the three lists below | system |
| `radius` | 0 to 20 (corner radius of a control, pt) | 8 |
| `border-width` | 1, 1.5, 2 or 3 (pt) | 1 |
| `letter-spacing` | -0.5 to 1.5 (pt) | 0 |
| `control-shape` | `"pill"` or `"rounded"` (buttons, chips and fields as rectangles with the corner radius) | `"pill"` |
| `contrast` | `"standard"` or `"high"` (stronger lines, hover and selection; secondary text at 7:1) | `"standard"` |
| `button-fill` | `"ink"` or `"accent"`: what the main buttons (Send, a dialog's confirm) are filled with; their label is picked to read on it | `"ink"` |
| `depth` | `"flat"` (lines alone) or `"lifted"` (messages, the composer and menus raised with a soft shadow); applies when there is no shadow | `"lifted"` |
| `shadow-x`, `shadow-y` | -12 to 12 (pt) | 0 |
| `shadow-blur` | 0 to 32 (pt) | 0 |
| `shadow-spread` | -8 to 8 (pt) | 0 |
| `shadow-opacity` | 0 to 1; 0 is no shadow | 0 |

Omitted font and shape values inherit the preset's. Use `null` for the app default, including
`"font-sans": null` for the system font.

Use one of these font lists when choosing a font:

- Serif: `Georgia, "Songti SC", "Noto Serif CJK SC", serif`
- Monospace: `Menlo, Consolas, "PingFang SC", monospace`
- Geometric: `Futura, "Century Gothic", "PingFang SC", sans-serif`

Be restrained. For a soft look use `"depth": "lifted"` and for a flat one `"depth": "flat"`; write
shadow values only for a hard offset shadow (`"shadow-x": 4, "shadow-y": 4, "shadow-opacity": 1`
with no blur) or a glow.

## Changing a theme

Start from the latest maka-theme block in the conversation, or from a theme the person pasted
(Copy theme on the theme settings page copies the current one). Change only what was asked and
write the whole block again. If you have neither, ask the person to copy their theme and paste it;
do not guess it.

When the person wants options, give at most three blocks, each with its own name.

Do not use a ```spec block for a theme, and do not write a theme to a file.
