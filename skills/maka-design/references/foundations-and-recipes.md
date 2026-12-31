# Layer 1 & Layer 2: Semantic Foundations and Visual Recipes

Import pure, zero-NSH helpers from `@maka-agent/ui/tokens` (or re-exported from `@maka-agent/ui`).

## 1. Pure Theme Derivation (`ds.foundation.pure-theme-derivation`, `rule`)

- Compute a full `ResolvedTheme` via `resolveTheme({ look, environment, accessibility })`.
- Preset Looks live in `presetLooks` enumerated by `lookIds`: `default`, `mono`, `paper`, `morandi`, `terminal`, `blueprint`, `bauhaus`, `brutalist`, `contrast`.
- Inside NSH components, always read the active theme with `useResolvedTheme()` instead of reading persisted workbench appearance state or branching on raw hex ternaries.

## 2. Per-Surface Contrast Validation (`ds.foundation.surface-contrast`, `rule`)

- Validate every `(foreground x actual surface x state overlay)` combination using `auditThemeContrast(theme)` and `auditLookContrast(look, appearance, accessibility?, options?)`.
- Never dim text with arbitrary `opacity` over tinted surfaces. Solve contrast against the actual composited fill via `compositeOver`, `compositeSurfaceState`, `readable`, `readableAcross`, and `contrast`.
- Minimum thresholds:
  - Body / secondary / muted text on any interactive surface: **>= 4.5:1** (**>= 7.0:1** when `accessibility.highContrast` is enabled).
  - Non-text UI chrome (status dots, borders, focus rings, icons): **>= 3.0:1**.
- **Skip**: Controls explicitly marked `disabled` (exempt from WCAG contrast requirements).

## 3. Typography, Scaling & `tabular-nums` (`ds.foundation.typography-tabular-nums`, `rule`)

- Read sizes from `theme.typography.fontSizes` (`FONT_SIZES`) and weights from `FONT_WEIGHTS`; compute line heights via `proportionalLineHeight(fontSize)` so scaled UI never clips descenders.
- Font families resolve via `fontFamilies` and `resolveSansFont`.
- Always enable `tabular-nums` on dynamic numeric readouts: elapsed timers, progress percentages, badge counts, contrast ratios, and right-aligned metric columns.
- **Skip**: Static body paragraphs where proportional numerals read more naturally.

## 4. 7-Level Surface Hierarchy (`ds.recipe.surface-hierarchy`, `rule`)

Use `SURFACE_LEVELS` via `<Surface level="..." />` or `resolveSurfaceHierarchy` / `resolveSurfaceRecipe` (from `@maka-agent/ui/tokens` or `@maka-agent/ui`) / `resolveSurfaceStyle` (exported from the root `@maka-agent/ui` entry, not `@maka-agent/ui/tokens`):

| Level | Role | Typical usage |
| --- | --- | --- |
| `canvas` | App chrome / navigation rail | Left sidebar, window backdrop (may be dark in light themes) |
| `panel` | Primary workspace plane | Main content area, flat list container |
| `group` | Grouped section well | Settings sections, inspector property groups |
| `sheet` | Framed content surface | Cards, interactive canvases (terminal, editor, preview) |
| `inline` | Inset control well | Text inputs, segmented tracks, search wells |
| `floating` | Elevated transient chrome | Popovers, menus, floating capsules, tooltips |
| `modal` | Blocking dialog surface | Confirmation dialogs, unsaved-leave prompts |

- **Inset framing contract**: Keep flat lists directly on `panel` or `canvas` (no gratuitous card-inside-card boxes). Frame interactive canvases (terminals, code editors, previews) on `sheet` with an explicit focus ring.

## 5. Mixed-Polarity Chrome (`ds.recipe.mixed-polarity-chrome`, `rule`)

- A Look can pair a dark `canvas` sidebar (e.g., `#333333` charcoal or `#101010` obsidian in Paper Light) with a light `panel`.
- Pass `surface="canvas"` on `Button`, `IconButton`, `StatusDot`, `Pill`, `Divider`, `Callout`, and `EmptyState` rendered inside the sidebar so foregrounds and state overlays resolve against `theme.surfaces.canvas` and `sideMarkPalette` via `resolveStateLayers`.

## 6. Concentric Corner Radii (`ds.recipe.concentric-radius`, `rule`)

- Resolve semantic outer radii with `resolveCornerRadius` / `lookRadius` / `controlWellRadius`.
- Compute inner radii concentrically: `concentricRadius(outer, inset)` (clamped to `0` when outer is `0`, such as `terminal` or `brutalist`) or outer from inner via `outerConcentricRadius(inner, inset)`.
- Use `capsuleRadius(height)` for pills and progress bars (e.g., `12 pt` progress bar -> `6 pt` radius).
- Example: in `morandi` (`outer = 18`, `padding = 4`), the concentric inner row radius is `14` (`18 - 4`).

## 7. Translucent Capsule Fade (`ds.effect.translucent-capsule-fade`, `effect`)

- Optional effect for floating header capsules over scrolling content: derive capsule fill from the Look's floating surface with `alphaHex` / `withAlpha` instead of hardcoded white/black alpha hex, and reserve `72-88 pt` top fade clearance so scrolling text clears cleanly before intersecting the capsule.
- **Skip**: Terminal mode, high-contrast mode, or solid opaque toolbars.
