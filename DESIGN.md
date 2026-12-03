<!--
  Licensed to the Apache Software Foundation (ASF) under one
  or more contributor license agreements.  See the NOTICE file
  distributed with this work for additional information
  regarding copyright ownership.  The ASF licenses this file
  to you under the Apache License, Version 2.0 (the
  "License"); you may not use this file except in compliance
  with the License.  You may obtain a copy of the License at

      http://www.apache.org/licenses/LICENSE-2.0

  Unless required by applicable law or agreed to in writing,
  software distributed under the License is distributed on an
  "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
  KIND, either express or implied.  See the License for the
  specific language governing permissions and limitations
  under the License.
-->

# UI Design Specification

Maka is a desktop, terminal, and iPhone workspace for directing and supervising agents. The layout stays quiet, native, and compact: spacious where users read or make decisions, dense where side-by-side comparison matters. Activity, permissions, failures, and artifacts remain inspectable inline without turning the window into a telemetry dashboard.

The [NSH design guide](third-party/nsh/website/docs/design-guides.md) sets the foundation; this document specifies Maka's rules on top of it and holds only rules that span screens—the per-screen motion inventories NSH requires belong in the pull request. [`ui.tsx`](products/maka/workbench/app/ui.tsx) is the source of truth for design tokens—when prose and code diverge, update the wrong one in the same change. Terminal mode runs the same workbench on a character grid, gating desktop-only pixel geometry behind `platform.idiom === 'terminal'`.

## Visual hierarchy

- Every region has one focal point. An element earns its space only if it informs what the user does next.
- Strip away accent colors and decoration: the primary task, active selection, and next action must still read clearly from layout and contrast alone.

## Surfaces and borders

- Lines, not fills, set containers apart. On the content panel a container (a user message, a tool card, a summary, a settings group, the composer's field) is a sheet: the panel's own fill, a `lineSoft` hairline and a slight lift (`sheetStyle()`). Fills mark state and small inline things: a hovered, pressed or selected row, inline code, a code block, a track, a badge (`card`, `cardRaised`).
- Two weights of line: `line` frames (the content panel's edge, fields, menus, the composer's field), `lineSoft` sets apart what rests on the panel and divides rows within it. A sheet never sits inside another sheet; inside one, divide with a `lineSoft` rule.
- In both light and dark themes, the sidebar sits one step below the main panel, and the panel is framed by a `line`. Components inside the panel consume semantic region tokens (`panel`, `sheet`, `card`, `cardRaised`) from `ui.tsx` rather than raw palette steps.
- The composer has two rings (`composerTrayStyle`, `composerFieldStyle`): a tray in the sidebar's fill with a `lineSoft` line holds what docks above the field (conversation details, warnings) and frames the field, a sheet with the full `line`, `4 pt` inside it with concentric corners.
- Resting surfaces lift at most by `sheetElevation()` (`0 1px 2px -1px`, light only; in dark the line alone separates). Larger shadows are reserved for floating overlays (menus, popovers, modal dialogs): `floatingElevation()` (`0 12px 32px -6px`) for what floats and `dialogElevation()` (`0 24px 56px -12px`) for modal dialogs—large, soft and pulled in at the edges so they read as lift rather than outline.
- Avoid decorative gradients, glowing borders, neon accents, glassmorphism, sparkles, or ornamental "thinking" animations. The one exception is the new-conversation mark (`HeroMark`), whose strokes fade to transparent toward the greeting below it: single-color, `muted`, never glowing.

## Color

- The default palette is monochrome-first: cool, nearly colorless neutrals (`sidebar` < `background`/`surface` < `raised` < `pressed`) carry the hierarchy, and color is spent only where it means something.
- Foreground hierarchy uses `text`, `secondary`, and `muted`, reinforced by size, weight, and spacing. `muted` and `accentText` stay at or above 4.5:1 on every surface step, `raised` included.
- `action` (ink: `text` in each appearance) fills the one action a view leads with—Send, a dialog's or settings page's primary button, an update prompt—with `onAction` for its label and `actionHover` for hover and press. Keyboard focus never changes its fill: `actionFocusStyle()` draws a `2 pt` accent ring `2 pt` outside it, so focus reads apart from hover and the label keeps its contrast in every look. A view has at most one.
- `accent`, derived from the logo's blue, marks focus, current selection, links, switches that are on and unread dots. It does not fill primary buttons.
- `brand` is the logo's own blue (`#47a3e2`) for Maka's mark; looks use their accent.
- Semantic status colors (`warning`, `danger`, `success`) appear only to communicate actual state. Charts draw categorical series from `chartColors()`, never from status colors, unless the series means a status.
- Components read colors from `C`; literal color values belong only in theme definitions or data-driven content (avatar fills, ANSI output).
- Display numbers pass `number` values to `tr()` (or use [`numberFormat.ts`](products/maka/workbench/app/numberFormat.ts) outside `tr()`) for locale grouping and decimals; pass identifiers, line numbers, exit codes, revisions, and pixel dimensions as `string` to keep them ungrouped.

## Type

- The interface uses the platform's system font (SF Pro, Segoe UI Variable, the desktop's sans on Linux) and its system monospace for code; Maka ships no font files.
- Sizes come from `fontSizes`: `micro` 10 (badges, counters), `caption` 11, `small` 12 (metadata, menu details), `secondary` 13 (secondary rows, section headers), `body` 14 (reading text, inputs), `subtitle` 15 (third-level headings in replies), `title` 17 (pane, card and dialog titles), `heading` 22, `display` 28 (the one greeting a view may lead with). Components never write a literal size.
- Text is light by default. Weights come from `fontWeights`: `regular` for reading text and section headers, `medium` for emphasis (a selected row, a button's label, a chip), `semibold` only for dialog, page and pane titles.
- Section headers above rows (`Conversations`, `Pinned`, `Projects`, settings groups) use `sectionHeaderTextStyle()`: `secondary` size, regular weight, `muted`, so the rows under them lead.
- `displayTextStyle` (28/34, `-0.6` tracking, regular) and `titleTextStyle` (17/24, `-0.1` tracking, semibold) tighten tracking as size grows; body sizes keep the font's own spacing.

## Icons

- Desktop icons are Material Symbols Rounded at weight 300 ([`materialSymbols.ts`](products/maka/workbench/app/materialSymbols.ts), generated by `products/maka/workbench/scripts/material-symbols.mjs`): thin outlines drawn as filled shapes, 16 pt in rows and 18 pt in toolbars. Terminal mode keeps its glyphs.
- Selected and open states switch an icon to its filled variant (`<Icon filled>`) rather than only recoloring it: a selected navigation row, a panel's toggle while the panel is open.
- Provider marks (`brandMarks.json`) and file-type icons keep their own drawing; only their sizes follow the icon grid.

## Motion

- UI transitions take `durations.fast` (150 ms: press, hover, small reveals), `durations.base` (200 ms: something appearing or moving in place) or `durations.slow` (300 ms: something crossing the window), on the one `easeOut` curve (`cubic-bezier(0.165, 0.84, 0.44, 1)`).
- Ambient loops (shimmer, the thinking mark, room breathing) keep their own periods. Every motion honors Reduce Motion.

## Geometry and alignment

- **Spacing scale**: `2, 4, 8, 12, 16, 24, 32`. Tighter spacing binds related parts: parts inside a control sit closer than sibling controls, and sibling controls closer than distinct groups.
- **Corner radii**: `4` inline, `8` controls, `12` panels and popovers, `16`/`24` large cards and composer surfaces, `full` for circular buttons and pills. Nested corners stay concentric (`inner_radius = outer_radius - inset`).
- **Control heights**: `24`, `28`, or `32` (default `32`). Containers own their padding; parents own the gap between children—never patch alignment drift with ad-hoc local margins.
- **Shared axes**: Sibling elements snap to shared edges and centerlines; a 1 px misalignment between intended shared edges is a bug. In the composer (`radius 24`, `inset 8`, `32 pt` round buttons), the `+` icon aligns with the first character of the input, the send button sits equidistant from the right and bottom edges, toolbar items share one centerline, and the composer's tray aligns flush with both edges of the reading column, its field 4 pt inside. Icon buttons and disclosure rows extend `8 pt` outside the reading column so their glyphs land directly on the text edge.

## Interactive states

- Every interactive control implements hover, active/press, keyboard focus, disabled, and (where applicable) selected states via `ui.tsx`.
- Hover-revealed actions must also appear on keyboard focus, reserve their layout slot while hidden, and remain reachable from the context menu.
- Loading states match the exact bounding box of their ready state so transitions cause zero layout shift.

## Window shell

The desktop shell forms an inverted L: the sidebar and top strip share the `chrome` base fill, framing a rounded `panel` (`radius 12`, `inset 8` on top, right, and bottom) drawn with a `1 px` `line` frame; side-by-side split panes inside the panel separate with a `1 px` `line`.

Window chrome occupies a single `32 pt` top row: window controls and the sidebar toggle sit above the sidebar (moving into the panel header when the sidebar collapses), while each pane header aligns on the same vertical center—showing title, workspace badge, and a trailing segmented view switcher without repeating the title elsewhere.

Sidebar navigation keeps core actions (`New conversation` with `squarePen`, `Search conversations`) alongside user-pinned optional features (`Maka Bot`, `Automations`, `Rooms`) managed from a `More features` popover, and omits redundant filter entries such as `Waiting for you`. Navigation rows use `secondary` text and `muted` icons so conversation titles (`text`) stand out; selected rows use `raised` fill and `500` weight. A `Conversations` section header pairs a compact two-option segmented control (`Project` | `Time`) to switch between project grouping (`Projects` with a trailing `+` add-project action) and chronological order (`Recent`), separated from the scrolling list by a full-width `1 px` `line` hairline. Rail section headers (`Conversations`, `Pinned`, `Projects`, `Recent`) use `sectionHeaderTextStyle()` (`13 pt`, regular, `muted`), while `32 pt` project rows use `14 pt` `500` `text` with a leading `folderOpen` icon, trailing collapse chevron, and trailing `squarePen` new-conversation action; conversations under a project keep full-width hover/selected pills while insetting their titles by `32 pt` to align with the project name. Full-width `Show N more` rows use the `13 pt` caption scale, and a fixed trailing slot (inset `8 pt` from the right edge, aligned with the `32 pt` hover `More` button, with proportional trailing clearance on the title button) holds the active spinner, unread dot, compact relative timestamp, or hover `More` button so titles never shift horizontally.

## Conversation stream

- A new conversation leads with `HeroMark` (`56 pt`, `36 pt` when compact) stacked above the greeting in `displayTextStyle`, centered over the composer. The composer's Send is a round `action` button.
- Assistant prose renders directly on the reading column without avatars.
- Inter-agent messages render inside tool activity rows rather than user speech bubbles, collapsed by default with expandable source links and payloads.
- Each turn renders a single summary header from start to finish: `Working for 22s` while running, updating in place to `Worked for 37s · 2 thoughts · 3 tools` and auto-collapsing to the final answer on clean completion (unless the user manually toggled it). Turns that fail, stop, or pause for user input lead with their terminal status (`Stopped after 12s`) and stay expanded.
- Consecutive internal steps between assistant messages fold into an activity group (`Read files, ran commands`). On desktop, turns use two unindented lanes: a `24 pt` leading icon lane aligned with the reading column's left edge, and a content lane to its right. Expanded steps sit one lane inward behind a vertical guide line under the group icon.
- Step status occupies a fixed trailing slot and surfaces only errors, rejections, stops, or active spinners. Shell tool cards show the working directory once, prefix commands with `$`, label output only for `stderr`, and display exit codes only when non-zero.
- Loading older history keeps the reader's position; live output follows the end only while the reader is there.

## Floating overlays

Menus, selects, context menus, popovers, and modal dialogs are the only surfaces that combine a `line` border (`radius 12`) with drop shadow (`floatingStyle`, `menuRowStyle`, `ModalDialog.tsx`).

- **Menus and popovers** — `floating` surface with `4 pt` inset and `32 pt` concentric rows (`radius 8`, hover/focus `floatingRaised`). Rows use three lanes: `16 pt` icon at `12 pt`, label at `36 pt`, and trailing check/switch/shortcut/chevron. Every command in a menu uses a distinct icon; destructive actions sit last in `danger`; commands that open a prompt end with `…`. Active choices show an `accent` checkmark (never radio buttons). Press outside or `Escape` dismisses; menus carry neither title bars nor close buttons.
- **Dialogs** — `ModalDialog` centers over a scrim on `surface` fill (`inset 16`). Titles state the concrete action and target (`Delete “Roadmap”?`, weight `600`); body text adds only scope or consequence. Primary actions sit bottom-right (`Cancel` followed by a specific verb like `Delete` or `Save`—never generic `OK`/`Confirm`), with initial focus on `Cancel` for destructive prompts. `Escape` cancels; clicking the scrim dismisses lightweight launchers (command palette, search) but never discards form edits or active work.
- **Tooltips** — `tooltipStyle` / `richTooltipStyle` in floating tokens without shadow or color inversion, the narrowest floating surface at `280 pt` and four lines of text at most: a hint folds, and what a longer one cannot say belongs inline. A hovered image is the one preview that sets its own width, up to `480 pt`. Menu rows never carry tooltips.

## Settings pages

All settings screens compose primitives from [`SettingsPage.tsx`](products/maka/workbench/app/SettingsPage.tsx) without custom per-page layouts:

- Settings occupies the window's inverted-L shell as a peer workspace surface alongside Conversations and Rooms (keeping them mounted so drafts and streaming turns survive). The left rail leads with `Back to app` followed by category destinations (folding above the panel on narrow viewports); the panel header shows the category title (with Back navigation when nested) and at most one primary page action, without a modal close button. `Escape` steps back through nested subpages and unsaved-draft prompts before returning to the app.
- Grouped rows sit on a sheet over `panel` with aligned left text edges: label on the left, control on the right, and helper copy only when the label alone would be ambiguous.
- Switches and discrete pickers apply immediately; text inputs (names, keys, URLs, prompts) and coupled multi-field forms (server/model/proxy configs) commit via a sticky footer `Save` bar that appears once dirty. Navigating away with unsaved edits prompts for confirmation.
- Pages load on mount and window focus without manual Refresh buttons; failed loads surface an inline `Retry` action and error reason. Healthy rows stay quiet; actionable issues highlight in `warning`.

## iOS

The iPhone app keeps the same hierarchy and restraint, translated to touch.

- **Native first** — Navigation pushes, back gestures, menus, sheets, alerts, segmented controls, and keyboard transitions use system presentation and dismissal; never reimplement them. Custom motion offers a Reduce Motion equivalent: continuous marks and shimmers turn static, transitions become immediate.
- **Touch** — Every target is at least `44 pt`, even when the visible control is smaller, and nothing depends on hover. Primary actions (send, approve, submit) stay in thumb reach above the keyboard; a held press never changes its command.
- **Glass and legibility** — Liquid Glass is the one exception to the no-glassmorphism rule, and only for system chrome: bars, the composer field, toolbars. Cards and actions over transcript media stay opaque so contrast never depends on what scrolls beneath. Pressing changes a control's fill without dimming its label; status over glass animates the text, not the surface.
- **State in place** — Streamed status, counts, meters, and upload progress update in place without movement; no spinner or progress bar guesses at completion. Loading, error, and content share one frame. Placeholders wait `150 ms` before appearing, give way the moment content is ready, and never cover cached content. A failed change restores the last confirmed value.
- **Focus and reach** — The composer reflows with its content and follows the keyboard, carrying the transcript only when pinned to the end. Revealing content never moves focus. On short viewports, secondary chrome folds into a menu or sheet so everything stays reachable without crowding the screen.

## Visual verification

Inspect UI changes in the native desktop renderer across both light and dark themes at narrow and wide viewport widths. Shared-edge invariants belong in automated layout-bound assertions (such as `shell_shares_its_lines` in the desktop integration suite) rather than eyeball checks alone. On macOS, the offscreen test backend rasterizes Helvetica rather than SF Pro, so check optical text-to-icon centering in a real desktop window. Check iOS changes on a device or simulator with Reduce Motion both off and on.
