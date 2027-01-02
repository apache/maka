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

The [NSH design guide](third-party/nsh/website/docs/design-guides.md) sets the foundation; this document specifies Maka's rules on top of it and holds only rules that span screens; the per-screen motion inventories NSH requires belong in the pull request. [`@maka-agent/ui`](packages/maka-ui/src/index.ts) is the source of truth for design tokens; when prose and code diverge, update the wrong one in the same change. Terminal mode runs the same workbench on a character grid, gating desktop-only pixel geometry behind `platform.idiom === 'terminal'`.

## Visual hierarchy

- Every region has one focal point. An element earns its space only if it informs what the user does next.
- Strip away accent colors and decoration: the primary task, active selection, and next action must still read clearly from layout and contrast alone.

## Surfaces and borders

Maka's surface system follows a few generating rules, learned from Google Antigravity's; tokens in `@maka-agent/ui` encode them, and components read the tokens, never raw steps.

- **Three-layer canvas, content at the extreme.** The content `panel` is the window's lightest surface in light and its darkest in dark; the sidebar and title bar (`chrome`) sit one step toward the middle (about 2% ink in light, 4% white in dark); sheets and menus step from the panel (a step lighter in dark). The panel floats `8 pt` inside the canvas with `radius 12` and a `lineSoft` hairline.
- **One ink, many opacities.** Lines and states are the ink (`text`) at a fixed opacity, so each reads alike on every surface: `lineSoft` 6% (7% dark) outlines what rests on the panel and divides rows; `line` 9% (11% dark) frames a field and marks a focused composer. Only surfaces and text levels are solid colors.
- **Containers by line, fills for state.** A container on the panel (a tool card, a summary, a settings group) is a sheet (`sheetStyle()`): the sheet's fill and a `lineSoft` line, flat. A message is a lifted sheet (`sheetStyle(corner, true)`). `card` and `cardRaised` fill only small inline things: inline code, a track, a badge, a well. A sheet never sits inside another sheet; inside one, divide with a `lineSoft` rule.
- **States are layers.** Hover, press and selection lay the ink over whatever the element rests on (`stateLayer`, or `layered(fill, state)` for an element with a fill): 4.2% for a sidebar row's hover, 6% hover, 7.5% selected, 9% pressed, a little stronger in dark. A selected row adds a `1 pt` inset ring of ink (`selectedRowStyle()`). A hover raises a muted label one text level. Keyboard focus never changes a fill: it draws a `2 pt` ring in the accent at 55% (`focusRingColor()`). Disabled is 50% opacity. No surface has a hover color of its own. All workbench, web, and plugin buttons route through `Button` / `IconButton` in [`@maka-agent/ui`](packages/maka-ui/src/index.ts) (and `Button` in [`mobile-core/app/ui/Button.tsx`](products/maka/mobile-core/app/ui/Button.tsx) on mobile) so hover, press, focus, and disabled feedback are active by default and opt-out requires an explicit `emphasis="bare"` (or `bare` on iOS).
- **One elevation recipe.** Whatever lifts is drawn alike: a `1 pt` highlight along its top edge, a ring of ink where it has no border, and two shadows, a large soft one pulled in at its edges and a small contact one; dark shadows are several times stronger. Level 0 is flat (the panel, a card), level 1 lifts a message, the composer and a raised control (`sheetElevation()`, `raisedControlStyle()`), level 2 what floats (`floatingElevation()`), level 3 a modal dialog (`dialogElevation()`). A look's own shadow replaces the recipe; a flat look (`depth: flat`) lifts nothing to level 1 and draws no highlight, and what floats keeps the recipe's shadows. The highlight is the `highlight` token, a tint of a look's background. Avatar fills and chart series are identity colors and do not follow a look.
- **The composer has two rings** (`composerTrayStyle`, `composerFieldStyle`): a tray in the sidebar's fill ringed by `lineSoft` holds what docks above the field (conversation details, warnings) and frames the field `4 pt` inside it with concentric corners. The field is a lifted sheet with its own `lineSoft` ring; focus darkens that ring to `line` instead of drawing the accent. A user message reuses the field's shape, so what was sent looks like where it was written.
- Avoid decorative gradients, glowing borders, neon accents, glassmorphism, sparkles, or ornamental "thinking" animations. The new-conversation mark (`HeroMark`) fades its single-color `muted` strokes toward the greeting. The centered Baka identity capsule is the only translucent desktop control. Its menu uses solid `C.floating`. The task board and conversation surfaces stay opaque.

## Color

- The default palette is monochrome-first: cool, nearly colorless neutrals carry the hierarchy, and color is spent only where it means something. The accent appears on focus rings, a current selection, links, a switch that is on and unread dots, and nowhere else.
- Foreground hierarchy uses `text`, `secondary`, and `muted`, reinforced by size, weight, and spacing. `muted` and `accentText` stay at or above 4.5:1 on every surface step, `raised` included.
- `action` (ink: `text` in each appearance, or the accent where a look sets `button-fill` to `accent`) fills the one action a view leads with—Send, a dialog's or settings page's primary button, an update prompt—with `onAction` for its label and `actionHover` for hover and press. Keyboard focus never changes its fill: `actionFocusStyle()` draws a `2 pt` accent ring `2 pt` outside it, so focus reads apart from hover and the label keeps its contrast in every look. A view has at most one.
- `accent`, derived from the logo's blue, marks focus, current selection, links, switches that are on and unread dots. It fills primary buttons only where a look sets `button-fill` to `accent`.
- `brand` is the logo's own blue (`#47a3e2`) for Maka's mark; looks use their accent.
- Semantic status colors (`warning`, `danger`, `success`) appear only to communicate actual state. Charts draw categorical series from `chartColors()`, never from status colors, unless the series means a status.
- Components read colors from `C`. Reserve literal colors for theme definitions, identity treatments (avatar fills and the Baka capsule) and data-driven content such as ANSI output.
- Display numbers pass `number` values to `tr()` (or use [`numberFormat.ts`](products/maka/workbench/app/numberFormat.ts) outside `tr()`) for locale grouping and decimals; pass identifiers, line numbers, exit codes, revisions, and pixel dimensions as `string` to keep them ungrouped.

## Type

- The interface uses the platform's system font (SF Pro, Segoe UI Variable, the desktop's sans on Linux) and its system monospace for code; Maka ships no font files.
- Sizes come from `fontSizes`: `micro` 10 (badges, counters), `caption` 11, `small` 12 (metadata, menu details), `secondary` 13 (secondary rows, section headers), `body` 14 (reading text, inputs), `subtitle` 15 (third-level headings in replies), `title` 16 (pane, card and dialog titles), `heading` 20, `display` 24 (the one greeting a view may lead with). The interface is a dense 14-point world: rows are about `32 pt` everywhere (sidebar, tool steps, menus), icons `16 pt` in `24`/`28 pt` targets, and figures that line up are tabular. Components never write a literal size.
- Text is light by default. Weights come from `fontWeights`: `regular` for reading text and section headers, `medium` for emphasis (a selected row, a button's label, a chip), `semibold` only for dialog, page and pane titles.
- Section headers above rows (`Conversations`, `Pinned`, `Projects`, settings groups) use `sectionHeaderTextStyle()`: `small` size, medium weight, `muted`: a label the rows under it outrank.
- `displayTextStyle` (24/32, `-0.6` tracking, regular) and `titleTextStyle` (16/24, `-0.2` tracking, semibold) tighten tracking as size grows; body sizes keep the font's own spacing.

## Icons

- Desktop icons are Material Symbols Rounded at weight 500 ([`materialSymbols.ts`](products/maka/workbench/app/materialSymbols.ts), generated by `products/maka/workbench/scripts/material-symbols.mjs`): outlines drawn as filled shapes whose stroke weight matches 14 pt regular body text stems (~1.1–1.2 pt at 16 pt), 16 pt by default, 14–15 pt in compact toolbar controls, and 12–13 pt inline. Terminal mode keeps its glyphs.
- An icon paired beside a label uses the label's foreground tier (or `secondary` beside `text` titles) rather than stepping down to `muted`; stroked outlines already carry less ink than text of the same color. `muted` stays for standalone low-priority icons (trailing chevrons, hover `More` actions, icon-only utility toggles).
- Selected and open states switch an icon to its filled variant (`<Icon filled>`) rather than only recoloring it: a selected navigation row, a panel's toggle while the panel is open.
- Provider marks (`brandMarks.json`) and file-type icons keep their own drawing; only their sizes follow the icon grid.

## Motion

- UI transitions take `durations.fast` (150 ms: press, hover, small reveals), `durations.base` (200 ms: something appearing or moving in place) or `durations.slow` (300 ms: something crossing the window), on the one `easeOut` curve (`cubic-bezier(0.16, 1, 0.3, 1)`, ease-out-expo). Color changes fast; space changes slower: a color or opacity takes `fast`, what moves or resizes `base` or `slow`. Under Reduce Motion only opacity changes.
- Ambient loops (shimmer, the thinking mark, room breathing, sidebar status marks) keep their own periods. Every motion honors Reduce Motion.
- Activity indicators split by surface: the main conversation canvas (turns, active working banner, and tool cards) owns the five-state `AgentLoader`; sidebar rows use `SidebarStatusMark`, a slow grey arc (1600 ms), and stop immediately when hidden, collapsed, or under Reduce Motion.
- Sidebar and board rows tell state by shape, not by a word or a dot: a solid orange `?` bubble is work stopped until the person answers, an outlined grey `?` bubble is a question that can wait, a grey circled `!` went wrong, a blue dot is unread. In Rooms and Conversations the left column tells only where a row belongs, and its state stands in one column at the right end; a room shows its unread count there. A folded project shows its most pressing state: stopped, then working, then unread. The state gives way to a button that comes up on hover. A room's tile (`SidebarRoomTile`) has one dot for each Agent inside, up to four, and a ring around one while an Agent works. Orange is only for stopped work; failure is never red here.

## Geometry and alignment

- **Spacing scale**: `2, 4, 8, 12, 16, 24, 32`. Tighter spacing binds related parts: parts inside a control sit closer than sibling controls, and sibling controls closer than distinct groups.
- **Corner radii**: anything pressed is a pill (`PILL`: buttons, chips, pickers, fields; `controlStyle()` is one), or a rectangle with the look's radius where the look's `control-shape` is `rounded`; rows are `8`; containers step `12` (the panel, menus, cards) → `16`/`20` (large cards, messages) → `24` (the composer's field, dialogs); `4` inline. Nested corners stay concentric (`inner_radius = outer_radius - inset`).
- **Control heights**: `24`, `28`, or `32` (default `32`). Containers own their padding; parents own the gap between children—never patch alignment drift with ad-hoc local margins.
- **Shared axes**: Sibling elements snap to shared edges and centerlines; a 1 px misalignment between intended shared edges is a bug. In the composer (`radius 24`, `inset 8`, `32 pt` round buttons), the `+` icon aligns with the first character of the input, the send button sits equidistant from the right and bottom edges, toolbar items share one centerline, and the composer's tray aligns flush with both edges of the reading column, its field 4 pt inside. Icon buttons and disclosure rows extend `8 pt` outside the reading column so their glyphs land directly on the text edge.

## Interactive states

- Every interactive control implements hover, active/press, keyboard focus, disabled, and (where applicable) selected states via `@maka-agent/ui`.
- Hover-revealed actions must also appear on keyboard focus, reserve their layout slot while hidden, and remain reachable from the context menu.
- Loading states match the exact bounding box of their ready state so transitions cause zero layout shift.

## Window shell

The desktop shell forms an inverted L: the sidebar and top strip share the `chrome` base fill, framing a rounded `panel` (`radius 12`, `inset 8` on top, right, and bottom) drawn with a `1 px` `lineSoft` hairline; side-by-side split panes inside the panel separate with a `1 px` `line`.

Window chrome occupies a single `32 pt` top row: window controls and the sidebar toggle sit above the sidebar (moving into the panel header when the sidebar collapses), while each pane header aligns on the same vertical center—showing title, workspace badge, and a trailing segmented view switcher without repeating the title elsewhere.

One 240 pt inset sidebar stays in place as the main page changes. Search stays above three areas that share the remaining height, `24 pt` apart: Baka with its tasks on one pale fill, Rooms, and Conversations. Collapsed sections take only their header row, short sections shrink to fit and return spare space, and competing long lists preserve a usable Conversations viewport. Baka's area has no headers: stopped tasks lead and never fold, then questions that can wait, then running tasks, which fold into one `N in progress` row past two; rows keep their places while the pointer is over the sidebar. Long task lists fold with a row (`SidebarFoldRow`): `N more …`, then `Show less` at the end of the open list. A project lists all its conversations and folds only from its name; a name pressed at the top of the list stays there while enough rows follow it. Rooms are one list that scrolls as a whole: it shows six and a half rows, or all of them up to seven, and the half row fades to show that the list goes on. The section's name folds and opens it at the same place, with its arrow always visible, and carries the mark of an unread or waiting room that is out of sight. Rooms shared by others sit in the same list with a globe in the tile. Rows show no times; the tooltip has them, and conversations untouched for two weeks step back to `secondary`. Project, Group and Time regroup the same conversations. Automations and Settings stay at the bottom. Search includes archived conversations. Baka uses a single right panel, initially 320 pt wide. Its 36 pt header keeps Tasks, Proactive discovery, Stage and Details in fixed 28 pt slots. Only Needs you contributes to task badges. Its three buckets (Needs you, In progress, Done) collapse independently. Done starts collapsed. The main page retains its 560 pt minimum, with navigation temporarily undocked when space runs short. A compact Stage lists resources and shells in one selector. Fullscreen retains the tab strip. Switching destinations keeps terminal sessions mounted and removes keyboard focus from the hidden pane. Rail section headers (`Conversations`, `Pinned`, `Projects`, `Recent`) use `sectionHeaderTextStyle()` (`12 pt`, medium, `muted`), and every row starts with a `20 pt` mark column, so project names, conversations and rooms share one text edge. A project's folder is always a grey outline, its name stays at the top while its conversations scroll and fade out under it, `16 pt` sets an open project apart, and a conversation under another indents by the mark column. The hover `More` button overlays the row's end.

### Baka identity

The optional `38 pt` avatar overlaps the capsule by `6 pt` on one computer and `8 pt` on multiple computers. The body is `32 pt` or `42 pt` tall respectively. Only its background uses masked `4 px` blur, a single uniform tint, a hairline, a top inset highlight and a soft shadow, with no inner pill behind the label. Light mode uses 50% white tint, 6% black border and 55% white highlight; dark mode uses 59% `rgb(20, 20, 24)` tint, 10% white border and 14% white highlight so single-layer glass keeps at least 4.5:1 text contrast even over bright images and scrolled prose. Keep the avatar sharp, keep the outer trigger `surface="bare"` so hover never paints a rectangle behind the avatar, and apply restrained tint and border feedback on the capsule body itself.

Chat fades only the first `32 pt` of the list. Initial placement, search and turn jumps clear the full capsule by `6 pt`. Trajectory keeps the capsule and board toggle mounted, aligns the named return action across from the toggle and reserves the same space above its toolbar. Only the name may truncate.

The `216 pt` menu groups Trajectory, then Memory, Notes and Appearance, then Start over. With multiple computers, a switcher showing offline status and pending counts comes first and the menu widens to `300 pt`.

## Conversation stream

- A new conversation leads with `HeroMark` (`56 pt`, `36 pt` when compact) stacked above the greeting in `displayTextStyle`, centered over the composer. The composer's Send is a round `action` button.
- Assistant prose renders directly on the reading column without avatars.
- Inter-agent messages render inside tool activity rows rather than user speech bubbles, collapsed by default with expandable source links and payloads.
- Each turn renders a single summary header from start to finish: `Working for 22s` while running, updating in place to `Worked for 37s · 2 thoughts · 3 tools` and auto-collapsing to the final answer on clean completion (unless the user manually toggled it). Turns that fail, stop, or pause for user input lead with their terminal status (`Stopped after 12s`) and stay expanded.
- Consecutive internal steps between assistant messages fold into an activity group (`Read files, ran commands`). On desktop, turns use two unindented lanes: a `24 pt` leading icon lane aligned with the reading column's left edge, and a content lane to its right. Expanded steps sit one lane inward behind a vertical guide line under the group icon.
- Step status occupies a fixed trailing slot and surfaces only errors, rejections, stops, or active spinners. Shell tool cards show the working directory once, prefix commands with `$`, label output only for `stderr`, and display exit codes only when non-zero.
- Loading older history keeps the reader's position; live output follows the end only while the reader is there.

## Floating overlays

Menus, selects, context menus, popovers, and modal dialogs float: a `lineSoft` ring (`radius 12`; dialogs `24`) with a level-2 or level-3 shadow (`floatingStyle`, `menuRowStyle`, `ModalDialog.tsx`).

- **Menus and popovers** — `floating` surface with `4 pt` inset and `32 pt` concentric rows (`radius 8`, hover and keyboard focus the hover layer). Rows use three lanes: `16 pt` icon at `12 pt`, label at `36 pt`, and trailing check/switch/shortcut/chevron. Every command in a menu uses a distinct icon; destructive actions sit last in `danger`; commands that open a prompt end with `…`. Active choices show an `accent` checkmark (never radio buttons). Press outside or `Escape` dismisses; menus carry neither title bars nor close buttons.
- **Dialogs** — `ModalDialog` centers over a scrim on the `floating` fill (`radius 24`, `inset 16`). Titles state the concrete action and target (`Delete “Roadmap”?`, weight `600`); body text adds only scope or consequence. Primary actions sit bottom-right (`Cancel` followed by a specific verb like `Delete` or `Save`—never generic `OK`/`Confirm`), with initial focus on `Cancel` for destructive prompts. `Escape` cancels; clicking the scrim dismisses lightweight launchers (command palette, search) but never discards form edits or active work. A dialog with nothing to submit has no footer `Close`: `DialogClose` ends its title row, and `Escape` or a press on the scrim closes it too. A footer holds only a decision or an action on the whole dialog; an action on one item sits with that item.
- **Close marks** — An `×` closes the one thing it is attached to: a tab, a dialog, a floating card, a conversation opened beside another. A docked pane folds away instead, so its control is `panelRightClose`, never a second `×` beside its tabs' own.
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
- **Reply sections** — The outline control follows the top visible complete reply without relayout. Native menu press, dismissal and numbered heading selection; align the chosen block below context and return with system scrolling (instant with Reduce Motion). Reuse the reading return control and pressed fill. No new drag, hover, progress or continuous motion; loading, streaming and cell recycling never initiate navigation.
- **Transcript reading motion** — Direct vertical travel folds pinned context to one row and fades an idle workspace pill (150 ms, immediate with Reduce Motion); reverse travel, reaching the start or fitting the viewport restores them. Page geometry switches immediately to keep native snap offsets exact. Keep the expanded transcript gutter, native scrolling and momentum, pin paging, press fills, menu presentation and keyboard transitions. Live status and counts update in place; loading, streaming and jumps never drive the fold.
- **Pending review motion** — Keep native navigation, back gestures and button press feedback. Keep decision buttons unavailable until the response arrives. Replace the status in place; on settlement, failure or a missing request, scroll to the first row natively (immediate with Reduce Motion). No extra transition for live updates or retries.

## Visual verification

Inspect UI changes in the native desktop renderer across both light and dark themes at narrow and wide viewport widths. Shared-edge invariants belong in automated layout-bound assertions (such as `shell_shares_its_lines` in the desktop integration suite) rather than eyeball checks alone. On macOS, the offscreen test backend rasterizes Helvetica rather than SF Pro, so check optical text-to-icon centering in a real desktop window. Check iOS changes on a device or simulator with Reduce Motion both off and on.

### iPhone message selection motion

More and a held reply header open the same system menu, outside selectable Markdown. Entering selection dismisses the keyboard and swaps the measured bottom dock in place; the transcript stays mounted. The shared buttons use pressed fills, not hover. Checks, count, disabled actions and folded-reply loading update in place. Cancel stops pending quote reads and restores the draft without focusing it. Draft quotes page only on a horizontal swipe; the overview, share sheet and image preview use native presentation. Reduce Motion keeps the dock swap immediate and leaves system transitions to iOS.
