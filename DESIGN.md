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

Maka is a desktop and terminal workspace for directing and supervising agents. The layout stays quiet, native, and compact: spacious where users read or make decisions, dense where side-by-side comparison matters. Activity, permissions, failures, and artifacts remain inspectable inline without turning the window into a telemetry dashboard.

The [NSH design guide](third-party/nsh/website/docs/design-guides.md) sets the foundation; this document specifies Maka's rules on top of it. [`ui.tsx`](products/maka/workbench/app/ui.tsx) is the source of truth for design tokens—when prose and code diverge, update the wrong one in the same change. Terminal mode runs the same workbench on a character grid, gating desktop-only pixel geometry behind `platform.idiom === 'terminal'`.

## Visual hierarchy

- Every region has one focal point. An element earns its space only if it informs what the user does next.
- Strip away accent colors and decoration: the primary task, active selection, and next action must still read clearly from layout and contrast alone.

## Surfaces and borders

- Establish depth with surface fills (`background`, `surface`, `raised`) first, a hairline border second, and shadow last.
- Use at most one separator per boundary—either a fill step, a border line, or a shadow, never two on the same edge.
- In both light and dark themes, the sidebar sits one step below the main panel, while cards resting on the panel (composer, user bubbles, tool cards, code blocks) sit one step above (`card`, and `cardRaised` for interactive fills inside a card). Components inside the panel consume semantic region tokens from `ui.tsx` rather than raw palette steps.
- Resting surfaces stay flat. Shadows are reserved for floating overlays (menus, popovers, modal dialogs): `floatingElevation()` (`0 12px 32px -6px`) for what floats and `dialogElevation()` (`0 24px 56px -12px`) for modal dialogs—large, soft and pulled in at the edges so they read as lift rather than outline.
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
- **Shared axes**: Sibling elements snap to shared edges and centerlines; a 1 px misalignment between intended shared edges is a bug. In the composer (`radius 24`, `inset 8`, `32 pt` round buttons), the `+` icon aligns with the first character of the input, the send button sits equidistant from the right and bottom edges, toolbar items share one centerline, and the composer card aligns flush with both edges of the reading column. Icon buttons and disclosure rows extend `8 pt` outside the reading column so their glyphs land directly on the text edge.

## Interactive states

- Every interactive control implements hover, active/press, keyboard focus, disabled, and (where applicable) selected states via `ui.tsx`.
- Hover-revealed actions must also appear on keyboard focus, reserve their layout slot while hidden, and remain reachable from the context menu.
- Loading states match the exact bounding box of their ready state so transitions cause zero layout shift.

## Window shell

The desktop shell forms an inverted L: the sidebar and top strip share the `chrome` base fill, framing a rounded `panel` (`radius 12`, `inset 8` on top, right, and bottom). The sidebar and main panel separate by fill step alone; side-by-side split panes inside the panel separate with a `1 px` `line`.

Window chrome occupies a single `32 pt` top row: window controls and the sidebar toggle sit above the sidebar (moving into the panel header when the sidebar collapses), while each pane header aligns on the same vertical center—showing title, workspace badge, and a trailing segmented view switcher without repeating the title elsewhere.

Sidebar navigation keeps core actions (`New conversation` with `squarePen`, `Search conversations`) alongside user-pinned optional features (`Maka Bot`, `Automations`, `Rooms`) managed from a `More features` popover, and omits redundant filter entries such as `Waiting for you`. Navigation rows use `secondary` text and `muted` icons so conversation titles (`text`) stand out; selected rows use `raised` fill and `500` weight. A `Conversations` section header pairs a compact two-option segmented control (`Project` | `Time`) to switch between project grouping (`Projects` with a trailing `+` add-project action) and chronological order (`Recent`), separated from the scrolling list by a full-width `1 px` `line` hairline. Rail section headers (`Conversations`, `Pinned`, `Projects`, `Recent`) use `sectionHeaderTextStyle()` (`13 pt`, regular, `muted`), while `32 pt` project rows use `14 pt` `500` `text` with a leading `folderOpen` icon, trailing collapse chevron, and trailing `squarePen` new-conversation action; conversations under a project keep full-width hover/selected pills while insetting their titles by `32 pt` to align with the project name. Full-width `Show N more` rows use the `13 pt` caption scale, and a fixed trailing slot (inset `8 pt` from the right edge, aligned with the `32 pt` hover `More` button, with proportional trailing clearance on the title button) holds the active spinner, unread dot, compact relative timestamp, or hover `More` button so titles never shift horizontally.

## Conversation stream

- A new conversation leads with `HeroMark` (`56 pt`, `36 pt` when compact) stacked above the greeting in `displayTextStyle`, centered over the composer. The composer's Send is a round `action` button.

- On iOS, approaching a pagination edge shows a quiet loading label in place, with a retry action only on failure. Prepending history keeps the reading position without animation; live updates follow the end only while the reader is there.

- Assistant prose renders directly on the reading column without avatars.
- Inter-agent messages render inside tool activity rows rather than user speech bubbles, collapsed by default with expandable source links and payloads.
- Each turn renders a single summary header from start to finish: `Working for 22s` while running, updating in place to `Worked for 37s · 2 thoughts · 3 tools` and auto-collapsing to the final answer on clean completion (unless the user manually toggled it). Turns that fail, stop, or pause for user input lead with their terminal status (`Stopped after 12s`) and stay expanded.
- Consecutive internal steps between assistant messages fold into an activity group (`Read files, ran commands`). On desktop, turns use two unindented lanes: a `24 pt` leading icon lane aligned with the reading column's left edge, and a content lane to its right. Expanded steps sit one lane inward behind a vertical guide line under the group icon.
- Step status occupies a fixed trailing slot and surfaces only errors, rejections, stops, or active spinners. Shell tool cards show the working directory once, prefix commands with `$`, label output only for `stderr`, and display exit codes only when non-zero.

## Floating overlays

Menus, selects, context menus, popovers, and modal dialogs are the only surfaces that combine a `line` border (`radius 12`) with drop shadow (`floatingStyle`, `menuRowStyle`, `ModalDialog.tsx`).

- **Menus and popovers** — `floating` surface with `4 pt` inset and `32 pt` concentric rows (`radius 8`, hover/focus `floatingRaised`). Rows use three lanes: `16 pt` icon at `12 pt`, label at `36 pt`, and trailing check/switch/shortcut/chevron. Every command in a menu uses a distinct icon; destructive actions sit last in `danger`; commands that open a prompt end with `…`. Active choices show an `accent` checkmark (never radio buttons). Press outside or `Escape` dismisses; menus carry neither title bars nor close buttons.
- **Dialogs** — `ModalDialog` centers over a scrim on `surface` fill (`inset 16`). Titles state the concrete action and target (`Delete “Roadmap”?`, weight `600`); body text adds only scope or consequence. Primary actions sit bottom-right (`Cancel` followed by a specific verb like `Delete` or `Save`—never generic `OK`/`Confirm`), with initial focus on `Cancel` for destructive prompts. `Escape` cancels; clicking the scrim dismisses lightweight launchers (command palette, search) but never discards form edits or active work.
- **Tooltips** — `tooltipStyle` / `richTooltipStyle` in floating tokens without shadow or color inversion, the narrowest floating surface at `280 pt` and four lines of text at most: a hint folds, and what a longer one cannot say belongs inline. A hovered image is the one preview that sets its own width, up to `480 pt`. Menu rows never carry tooltips.

## Settings pages

All settings screens compose primitives from [`SettingsPage.tsx`](products/maka/workbench/app/SettingsPage.tsx) without custom per-page layouts:

- Settings occupies the window's inverted-L shell as a peer workspace surface alongside Conversations and Rooms (keeping them mounted so drafts and streaming turns survive). The left rail leads with `Back to app` followed by category destinations (folding above the panel on narrow viewports); the panel header shows the category title (with Back navigation when nested) and at most one primary page action, without a modal close button. `Escape` steps back through nested subpages and unsaved-draft prompts before returning to the app.
- Grouped rows sit on `card` over `panel` with aligned left text edges: label on the left, control on the right, and helper copy only when the label alone would be ambiguous.
- Switches and discrete pickers apply immediately; text inputs (names, keys, URLs, prompts) and coupled multi-field forms (server/model/proxy configs) commit via a sticky footer `Save` bar that appears once dirty. Navigating away with unsaved edits prompts for confirmation.
- Pages load on mount and window focus without manual Refresh buttons; failed loads surface an inline `Retry` action and error reason. Healthy rows stay quiet; actionable issues highlight in `warning`.

### Remote Access motion

- Press, hover, focus and category selection reuse the shared Settings controls and rail.
- The footer, revoke confirmation and loading state use the shared Settings body and loading indicator.
- Relay rows and QR appear in place without moving focus; the QR stays still while visible so the camera can lock on.
- Connection status, SAS and expiry update without animation; SAS appears above the QR, which remains scannable until the invitation is consumed or expires. No gestures or additional motion in reduced motion mode.

## Visual verification

Inspect UI changes in the native desktop renderer across both light and dark themes at narrow and wide viewport widths. Shared-edge invariants belong in automated layout-bound assertions (such as `shell_shares_its_lines` in the desktop integration suite) rather than eyeball checks alone. On macOS, the offscreen test backend rasterizes Helvetica rather than SF Pro, so check optical text-to-icon centering in a real desktop window.

## iPhone motion inventory

| Change | Motion |
| --- | --- |
| Settings hierarchy, menus, confirmations and new-chat sheet | Native navigation, menu and sheet transitions; system owns back gestures and dismissal |
| Computer, room and inbox selection | Native segmented selection or shared pill color transition (150 ms); replace target-bound data without animating stale rows |
| Command and skill picker | Present the sheet from the floating composer, including above the keyboard. Search rows update in place; selecting a skill returns to the insertion point without sending. |
| Drafts, progress and load failures | Keep form position, show progress/errors inline; no animation on streamed status updates |
| First chat list, transcript, Pending and settings lists | Wait 150 ms before showing placeholders; one slow native opacity pulse per group, static under Reduce Motion. Swap to content without holding it back. |
| Chats, transcript and Pending connection status | Inline text shimmer during dials and online backoff, solid under Reduce Motion; static offline state while waiting for a network. No transition or placeholder over cached chats. |
| Conversation and Bot work | Desktop five-stroke mark (4 s) and native text shimmer; static mark and solid text under Reduce Motion |
| Approval actions | Approval press at 0.96 scale with a short opacity transition; no scale under Reduce Motion |
| Chat glass chrome | UIKit owns bar, menu and keyboard motion. The context pill does not intercept scroll gestures. The trailing bar items and More menu are native UIKit items. Composer, quote and sheet controls change fill without dimming their foregrounds. Jump to Latest scrolls, or jumps under Reduce Motion. |
| Diff, review and camera controls | Navigation glass follows the scroll edge. Quote and approval actions stay in thumb reach while the document scrolls and reserve room for its last row. Camera chrome and sheet actions change fill without dimming labels; no extra entrance animation or focus change. |
| Composer and transcript | Composer height, quotes, queue and live content reflow without a second animation. The composer and retained transcript rows follow NSH's keyboard transition when pinned to the tail. Keep the reading position otherwise. |
| Predicted draft | A suggestion adds one measured row without moving focus. Typing hides it immediately; tapping it fills the editor without sending or opening the keyboard. Press feedback uses the composer tint in both motion modes. |
| Short chat viewport | Context hides; quotes, pending sends, queue and Latest stay reachable in the composer menu. Sheets scroll above the keyboard and stay within the horizontal safe area. The quote sheet works offline. |

Approvals stay in a one-row layout, with short press feedback and no actions after resolution. In review detail, approval and answer submission float above the details and follow the keyboard. Question fields and options stay on solid cards, with full-width wrapping in both the transcript and review. Pending uses the system segmented control (pill fallback off iOS); settings disclosures use the existing grouped rows and native confirmation dialogs.

Computer settings use native pushes for editors, menus for workspace scope, and native alerts for destructive changes and project MCP consent. Lists refresh in place on return; saving and download status stay inline. System transitions honor Reduce Motion; no custom animation is needed for form or catalog updates.

Side questions push a chat with the same composer and quote tray. The first accepted fork replaces the draft with its real conversation; back and edge swipe keep the main transcript mounted. The system owns selection menus, context menus and the side-question sheet. Quote and link chips, anchor counts and submission feedback update in place.

### iOS chat: composer delivery dock

The dock sits inside the measured floating composer: a brief delivery status for
steer, a recoverable card on failure, and a single disclosure for the queue.
On short viewports it opens in a sheet from the composer menu, with one scroll
region for the whole dock. Showing the keyboard keeps an active queue edit in
its current presentation unless the window itself rotates to a short viewport.
Dock cards stay opaque so transcript media cannot lower action contrast. The
composer's Send sits inside the glass field; the compact actions menu and
keyboard toolbar use the same material without pulling focus from the draft.

| Change | Motion | Reduced motion |
| --- | --- | --- |
| Send and dock action press/hover | Opaque fill changes; distinct 44pt targets, no hover-only actions. | Immediate feedback |
| Keyboard toolbar press; model and compact menus | Translucent press tint for toolbar buttons; native menu presentation. | Immediate tint; system menu motion |
| Draft wraps | The field grows above Send; the button holds its bottom inset. | Same |
| Reconnecting over the composer glass | Pulse the letters, not the surface behind them. | Static status text |
| Clear or remove a draft quote | The quote strip updates in place; a light tint matches other glass controls on press. | Same |
| Sending → steering; queue count or preview changes | No movement for Host updates; keep the row's position | Same |
| Steer status arrives or lands | Fast opacity enter/exit; no delayed removal from the transcript handoff | Immediate |
| Queue disclosure, inline edit and review | Disclosure uses normal layout animation; editing and review reveal in place | Immediate |
| Failure card / optimistic user bubble | Immediate feedback; no scripted scroll for queue actions | Same |
| Composer context menu and More | Native presentation/dismissal | System setting |
| Selection or drag release | None added | — |
| In-flight RPC and waiting for next step | Pulsing mark for RPC; static mark while waiting | Static mark |

### iOS chat: reply controls and usage

| Change | Motion | Reduced motion |
| --- | --- | --- |
| Send, Stop and Continue | Opaque press tint and an in-place glyph swap in the 36pt control inside the input pill (44pt touch target). A held press never changes its command. | Same |
| Model and More | UIKit presents the menu. Telemetry refreshes do not replace menu actions. The model checkmark stays on the confirmed selection until save completes. | System setting |
| Thinking capsule | Opens above the measured composer, without moving the draft or transcript. The thumb and tick follow each step immediately, including Default; failure restores the confirmed step. Changing model or connection ends the drag. Compact layout dismisses the capsule. | Same |
| Usage & Details | Opens only from More, at one visible sheet height. Usage and speed update in place. | System setting |

### iOS chat: Session Goal

Inspect and manage the Goal from the navigation menu. The portrait context
pill may show its status, but never adds a row or takes a tap. The sheet keeps
the objective and next action ahead of meter details and secondary actions.
Its fields are separate from the chat draft, and the entire panel scrolls
above the keyboard.

| Change | Motion |
| --- | --- |
| Menu, sheet, swipe and destructive confirmation | Shared bottom sheet and platform menu/alert motion; honor Reduce Motion. |
| Press and focus | Shared opaque button fill changes immediately, without dimming the text. No selection indicator. |
| Form → details / budget editor → details | Replace in place and return to the top of the same scroll; no second sheet or focus grab. |
| Saving, live status and meter updates | Keep controls in place while saving; update text without animating elapsed time or auto-scrolling. Confirm successful changes with a haptic. |
