# DiffView

`DiffView` (`nsh/base`, `crates/nsh-base/src/diff/`) shows the changes between two texts as code review tools do:
side by side (`layout="split"`) or one over the other (`"unified"`), the words changed within lines highlighted, the
unchanged lines between changes collapsed into separators that expand, and the text highlighted with the `Editor`'s
syntaxes. The texts are `oldValue` and `newValue`, or the files of a unified `patch` (`git diff`'s, a pull request's).
As `TextView` and `Editor` do, it has a default look built from the theme's tokens, with added lines green and
deleted lines red (an exception to "No styles in NSH", `AGENTS.md`), every part of which the app restyles. The
user-facing page is `website/elements/diff-view.md`; how each module works inside is in its `//!` docs.

| File | What |
|---|---|
| `mod.rs` | The component: `DiffViewProps`, `DiffViewEvent` (`Change`, `LineNumberPress`, `StatsChange`, `LineSelectionChange`, `FileToggle`, `Scroll`, `HunkBoundsChange`, `VisibleRangeChange`), `DiffViewApi` (the ref's methods); the values: `DiffLayout`, `DiffInline`, `DiffIndicators`, `DiffSide`, `DiffExpand`, `DiffFileStatus` (`PropEnum`s), `DiffHunk`, `DiffHunkBounds`, `DiffStats`, `DiffSeparator`, `DiffChange`, `DiffLine`, `DiffLineRange`, `DiffAnnotation`, `DiffDecoration`, `DiffRevealOptions`, `DiffFile`, `DiffVisibleLines`, `DiffVisibleRange` (`JsObject`s) |
| `parts.rs` | The parts the app styles: one `parts!` list makes `DiffViewClasses`, `DiffViewStyles` (each a `PartStyle`) and `DiffViewPart` |
| `model.rs` | `DiffModel`: the line diff and its hunks, the pairs of changed lines that are alike, the words changed within a pair, reverting and accepting one hunk |
| `layout.rs` | `rows`: the rows a diff shows (`Row::Line`, `Row::Separator`; `Row::File`, a file header, made by `files.rs`), `Expansions` (what the user expanded of each gap), patch hunk headers |
| `files.rs` | A patch's files: each diffed on its own and joined into the two sides (`join`), their header rows (`Row::File`) and collapsing (`Files`), each hunk's highlighting (`Segment`), the default file header |
| `patch.rs` | Unified diffs: `parse_patch` into `FilePatch`es and `PatchHunk`s, the texts a view shows of a file (`FilePatch::texts`), applying a patch (`FilePatch::apply`) |
| `controller.rs` | `Dv` and `State`: the two sides (text, rope, line starts, highlighter, numbering, the app's decorations as `Piece`s), the model and rows, the revisions bindings subscribe to, what props and the ref do; the cells and spans of a row |
| `highlight.rs` | Exact edits to a side's rope and cached syntax tokens |
| `geometry.rs` | `Geometry`: each row's top and height (its wrapped lines, the annotations under it), finding the rows at a height; `wrap_starts`: where a line wraps at a column count |
| `review.rs` | What a reviewer does: line selection on the numbers (press, Shift-press, mouse drag), hover and the app's add control, annotations' heights, navigation between changes, the scroll position and the changes' bounds (an overview ruler's), the split sides' horizontal sync |
| `view.rs` | The view: the vertical scroll view, the sides (gutter and text), the separators, the app's hunk actions, annotations and add control |

## The model

- **Lines.** A text's lines are split after each `\n`, which stays part of its line for the diff: `"a\nb\n"` and
  `"a\nb"` both have two lines and their last lines differ, so a missing final line break is a change, as git shows
  it. A `\r` before the `\n` is content: texts are compared as they are.
- **The line diff** is imara-diff's histogram algorithm (`Algorithm::Histogram` on an `InternedInput` of the lines),
  then `postprocess_lines`, git's indent heuristic: a hunk that could start at several places slides to the one that
  keeps whole blocks together (a function added after another starts at its own first line, not inside the one
  before). The hunks are in order and never touch: equal lines separate them.
- **Whitespace.** With `ignoreWhitespace`, the line diff compares each line with its whitespace (ASCII spaces, tabs,
  form feeds and `\r`) removed, keeping its line break: lines that differ only in whitespace are unchanged, while a
  missing final line break still is a change. The lines show as they are, so a whitespace-only change reads as
  context.
- **Pairing.** Within a hunk, each deleted line is paired with the added line most like it, in order (`align`); lines
  not alike enough are paired in order as split views show them side by side, and the rest stand alone.
- **Inline changes.** A pair's changed ranges (`DiffModel::inline`) come from a diff of its tokens: words for `word`
  and `wordAlt` (CJK ideographs, kana and hangul are a word each), graphemes for `char`. `wordAlt` (the default) joins
  changed words one character apart, so a phrase reads as one change. Lines that changed almost entirely, and very
  long lines, get no ranges: the line's tint says enough.
- **Reverting and accepting** a hunk splice lines between the texts (`revert_hunk`: its old lines back into the new
  text; `accept_hunk`: its new lines into the old text), keeping each side's line breaks. The view shows the result at
  once and reports both texts with `onChange`; the app setting them back as props changes nothing more.

## Layout

`layout::rows` turns the model into rows. Split: a hunk's pairs side by side (`Modified` when both sides have a
line, `Deleted` or `Added` with a filler on the other side). Unified: a hunk's deleted lines, then its added lines.
Around each hunk `contextLines` unchanged lines show (3 by default); the unchanged lines between hunks, before the
first and after the last, are a gap, shown as one `Separator` row with how many lines it hides. Gaps are numbered
(gap 0 before hunk 0, gap `i` between hunks `i - 1` and `i`). `Expansions` keeps what the user revealed of each gap,
from its top (below the hunk above) and from its bottom (above the hunk below); the first gap expands up only, the
last down only, and a gap that would hide a single line, or none, shows in full. A new model
(other texts, a hunk reverted) clears the expansions. Rows are made only for what shows: a gap costs its shown lines
and one separator, so a big text with few changes lays out in time proportional to its rows.

## Patches

`patch.rs` reads the files of a unified diff: `git diff` and `git format-patch` (renames, copies, modes, new,
deleted and binary files; text before the first file, a commit message, is skipped) and `diff -u`. Errors name the
patch's line. A `DiffView` shows every file of the patch: its hunks' lines only (`FilePatch::texts`), so nothing
collapses, each hunk under a separator of its header (the text after the second `@@`, a function's name), and the
lines numbered as in the files (each side's `numbers`). Each file's path decides its language when `language` is not
set (`language` is every file's). A patch's texts are excerpts, so reverting and accepting hunks act only on
`oldValue` / `newValue`.

Files (`files.rs`): each file's texts are diffed on their own, then joined into the view's two texts, so the rows,
cells and ref work as for one file. A patch is compared block by block (`FilePatch::blocks`: a run of changed lines
between context lines, ended also by lines the headers show the patch skips); `ignoreWhitespace` compares each
contiguous run of hunks between header gaps (`FilePatch::runs`, context lines included), so lines that only changed
indentation can match across context lines while skipped lines between hunks keep them apart, and a hunk that changes
only whitespace shows its header and lines with no change counted. Indexes stay coherent this way:

- **Lines.** File `i`'s lines start at its `old_at` / `new_at` in the joined texts; each file's text ends with a line
  break there, so no two files share a line. Numbers restart with each file (one `numbers` entry per hunk of every
  file).
- **Hunks.** The joined model's hunks are the files' in order: `DiffHunk.index`, `goToHunk` and `renderHunkActions`
  count across files, a file's being `firstHunk..firstHunk + hunks` (`DiffFile`); `DiffHunk.file` is its file's index
  and its lines count in that file's texts. `stats()` and `onStatsChange` are the sum of the files'.
- **Hunk headers.** Their separators' `gap` counts across files.

A header row (`Row::File`, one row tall) is above each file when the patch has several files or the app sets
`renderFileHeader` (told the `DiffFile`: `path`, `oldPath` for renames and copies, `status`, `binary`, `added`,
`deleted`, `hunks`, `firstHunk`, `collapsed`). A collapsed file shows its header only; collapsed paths stay collapsed
while a new patch still has them. `collapseFile`, `expandFile` and `toggleFile` (the ref, by path) collapse and
expand, and each change is reported with `onFileToggle` (the default header toggles on a press; the app's calls
`toggleFile`). `files()` lists the files, `scrollToFile(path)` scrolls a header to the top, and `goToHunk` expands a
collapsed file first. Each hunk and side is highlighted on its own (`Segment`, a highlighter and rope per hunk): the
lines between two hunks are not in the patch, so neither a file's nor a hunk's syntax state runs into the next (a
comment left open at a hunk's end colors only that hunk); a frame's budget is shared among the hunks in view.
`FilePatch::apply` applies a patch to the old file's text, giving the new one.

## The view

The view is a vertical `Scroll` over a box of every row's height. The `Scroll` fills the view; a spacer in the flow of that height (plus `contentInset`) gives the view its rows' height when the app gives none, up to its `max-h-*`, and any height the app gives sizes it as before. In it sit the sides (two side by side for `split`,
one for `unified`), each a gutter of line numbers (two columns in `unified`: old and new) beside a horizontal
`Scroll` of the text, and over them the separators and the app's hunk actions. Only the rows in view are made, plus half
a viewport (at least 16 rows) on each side, with at least 40 rows' height before the viewport is known, in a window
that stays put while it covers the rows in view (`RowWindow`, as the `Editor`'s); `each` keeps the rows that stay in
it. A row's text is one `Text` of spans per wrapped line: runs of one syntax token and one inline state
(`controller::spans`). Widths and rows are measured in the font as drawn: the app's `fontSize` and `lineHeight` grown by
the user's text size (`fontScale`), as the core grows every text's (`controller::drawn_font`; the view's styles keep the
app's values, which the core grows). An unwrapped line is one line, clipped where its side ends, so a text the platform
draws a little wider than measured is cut rather than wrapped over the next row. Widths are columns of the font's `0` (tabs as 4 columns, wide characters, CJK, fullwidth forms and emoji, as 2: their East Asian Width, so a side's box is never narrower than its text, which would wrap over the rows below; a line number's column is rounded up to a whole point and a half more, as the platforms round a text's measured width up); the split sides are as wide as the
wider side's widest line and scroll sideways together (each side's `onScroll` scrolls the other, a move of under half a
point ending the echo).

Rows are not of one height: `Geometry` keeps every row's top (a prefix sum), found by binary search for the rows in
view and a press's row. A row is its lines (one, or with `softWrap` the wrapped lines of its line, in a split row the
taller side's) times `lineHeight`, plus the annotations under it. In a terminal a line is one Cell, whatever
`lineHeight` is (`terminal::row_height`): rows on another step would land on the Cell grid unevenly. A terminal's
`renderHunkActions` take a row of their own after each change's last row (and its annotations: `State::action_rows`),
since over the change's first row, as elsewhere, they would cover its code. Soft wrap counts columns, as widths do: the text box's
width (the new side's horizontal scroll view, reported by its layout) less the room around the text, in columns of
`0`, each line broken where the editor breaks its rows (`editor/line_break.rs`: after whitespace in code and
Latin text, between CJK characters as Unicode's line breaking allows, never inside a grapheme) at the last
opportunity that fits, else at the edge, whitespace hanging past it (`geometry::wrap_starts`); the view draws each
wrapped line as a `Text` of its spans, so rows' heights and what they
show agree. Annotations (`annotations`, drawn by `renderAnnotation`) are made the first time their row is among the rows made (the
ones in view and a reach around them, as the rows are: `view.rs` `annotations`), as a thread-heavy review has far more of
them than a screen shows, and stay made while their line is in the diff (`State::shown`: a card's own state, a comment
being written, is not lost when the view scrolls away; a collapsed line or a card the app drops makes it start again: the card is made again, as it always was; a switch of `layout` between split and unified makes every card's wrapper again, as it did, and what the app renders in it, under the render key `annotation:{id}` that does not change, moves to the new wrapper in the same batch).
Each reports its height from its layout; the rows of the annotations that reported are placed once for all the heights of a layout
pass (`State::annotation_height`, then `State::place_reported` after the render, each row in O(log N)), not all the rows for each. An annotation
that has not shown yet takes the mean height of those that did at the view's width (`State::annotation_estimate`;
a new width and the annotations that are gone start it again), so the rows below it are about where they will be, and a
split row's annotations stack on their side, the row taking the taller stack. A height of 0 is left out of the mean
(an app that renders a card's content after the commit that places it lays out empty first); that card still places
its own row. An app that renders a card's content after the commit that places it lays out the wrapper empty first: while the view aims at a target (below), an empty wrapper does not replace a height above 0 kept for its card (`State::annotation_height`'s `hold_empty`; the card that never had one takes it as it is), and the aim's end takes the empty wrappers held as the heights of their cards (`State::empties_released`), so a card that stays empty leaves no blank room. The view does not ask the core whether a card's content arrived: no signal of delivery, only the time below. The estimate is wrong by the difference to the real height, and the rows move when the annotation shows
or the app's `annotations` change: `Dv::rows_moved` keeps the row at the top of the view where it was with a relative
`ElementRef::scroll_by` (the core's `ScrollBy`, which keeps a drag, a glide and an animation going on, where a `ScrollTo`
ends them), and when the view aims at a target (the change, file, line or end it scrolled to) and the target is not where
the view goes now, it scrolls to the target again after it, animated while it is on its way. The aim holds only while the target
settles: it ends when the view has been on the target for 500 ms of the app's clock with no annotation changing the rows (`Dv::aim_waits_for_quiet`; the time starts when the view reaches the target and again with each change that moves the rows at or above the target line or the top row of the view, or the annotations list: the cards near the target show, and their content comes after; a card fully below them restarts nothing, and a split row only when its height, the taller side's, changes). With no annotations the aim ends as the view reaches the target. It ends too when the user drags or turns the wheel (`Dv::user_scrolled` ends the aim only: the navigation ends when the view reports another offset, so a wheel that moves nothing keeps the selected change). Every end of a navigation (`Dv::end_nav`) takes the empty wrappers held. After that the rows moving never scrolls the view
back, wherever a key, a scroll bar or the platform took it: the view has no listener for those, and the aim is bounded in time instead. Placing the cards of a layout pass is
O(A + k log N): `place_reported` walks every annotation A for the ones that did not show (their estimate moved), and each
row it places costs log N, for k rows. Aiming costs more: a pass that moves the rows of a view with a target looks the
target up (`Dv::target_offset`: the change, file or line is found by a walk over the N rows), and the scroll after it
looks it up once more, so O(N) twice at most per pass.

Revisions: `rev` (texts, rows, font, layout options, wrapping), `hl_rev` (highlighting progressed) and `geo` (rows
moved: an annotation's height).

**Line selection.** The gutter takes presses: a press selects its line on the gutter's side (unified: the number
column pressed, else the side the row has), a Shift-press extends from the anchor, and on the desktops the gutter
claims the mouse's touches (`claim_touches`, as the `Editor`'s rows do) so a drag selects the lines it goes over,
rows without a line on that side keeping the last one. A press without a drag also reports `onLineNumberPress`.
`onLineSelectionChange` reports each change of the selection (other texts clear it); `setSelectedLines` sets it
silently. `renderAddAnnotation` shows at the last selected line and at the hovered one (hovers counted over the rows,
the gutter and the control itself, the hover ending a frame after the last leaves, so moving onto the control keeps
it).

**Text selection.** Each side's text box (the `content` part, inside the side's horizontal scroll view) is a
selectable view (`Element::selectable`, `nsh_core::selection`), and every line's `Text` but a filler's carries
`userSelect: "text"` and the platform's own highlight (no `selectionColor`, so it stays apart from the line
selection's tint), so the code selects as any selectable text does on each platform: a drag across rows, a double
click a word, a triple click a line, Shift to extend, the platform's copy (Ctrl / Cmd+C, the terminal's Ctrl+Shift+C).
The gutter (numbers, signs, bars), the separators, file headers, hunk actions and annotations are outside those boxes,
so a copy holds only code, its lines joined by line breaks; a tab copies as the spaces the line shows it as (`expand_tabs`).
With `softWrap`, a wrapped line's later rows continue its first (`Element::continues_text`): a copy gives the line
whole, with no break where the wrap cut it, and a triple click selects all of its rows. A split view has two areas, one per side, so a selection
stays on the side it began on; a unified view has one. Line selection on the gutter is independent of it. Only the rows in view are mounted, so each area carries every line its side shows (`State::document`, a
`SelectionDocument` made once per layout of the rows, sharing the sides' texts) and each mounted line names its row
(`Element::__selection_document`, `__document_line`): the selection is kept in that document, so Select All, a copy
and an end that scrolled away cover the lines no row shows. Lines hidden behind a separator or in a collapsed file are
not in it. A `DiffView` inside an app's `selectable` view is part of that one area and selects only its mounted rows,
and so does the web, whose selection is the browser's.

**Navigation.** `nextHunk` / `previousHunk` go on from the change navigated to last until the user drags the view or turns the
wheel and the view moves (`Dv::user_scrolled` ends the aim, `Dv::scrolled_to` the navigation) or the view leaves the place it reached, the aim alive or not (a key, a bar, the platform:
`Dv::scrolled_to` clears the navigation, as the base did), or, after a wheel or a drag start, reports another offset than it had (`Nav.seen`; the distance to the target does not decide there); while the view has not reached the target and the aim runs, an offset the scroll view reports ends the navigation only when it is farther than the view is tall from the target and the navigation is not an animation (its own animation starts from where the view was, however far the target is). A new target (`Dv::scroll_to_target`, `setScrollOffset` to the end) ends the navigation before it (`end_nav`, which takes the empty wrappers held); the rows moving aim at the same target again (`aim_at`) and keep them. Otherwise they go on from the top of the view, so a
change near the end that cannot reach the top still counts; they wrap around. `currentHunk` is that change, else the
one at the top of the view, else the first starting in view.

**Revealing a line.** `revealLine` finds the line in the side's text (`State::text_line`: with a patch, through
the file's hunks, as decorations are, `file_runs`), makes it show, then places its row (`scroll_to_line`). A line
in collapsed unchanged lines shows through `State::expand_to`: its gap (the model's hunks, by binary search) is
expanded from the nearer end with `Expansions::show` (never less than was expanded) until the line and
`contextLines` lines past it show, the first gap only up and the last only down, as their separators expand; a
line of a collapsed file expands the file. The row's box is `Geometry`'s (`top`, `text_height`: wrapped lines and
the annotations above count, the line's own annotations are below the box), and `reveal_y` places it as
`ScrollAlignment` says (`nearest` as CSSOM View's); the scroll goes to a `Target::Line` (the line's top and where the reveal put it), so the
view aims at it again while the annotations above it show, as it does at a change; without an animation it sets `scroll_y` at once, as `setScrollOffset` does, so the
rows in view and a reveal right after it follow. Before the first layout it waits as the other jumps do
(`Jump::Line`).

**Scroll position.** `onScroll` reports the vertical scroll view as `ScrollEvent`'s keys do (`offset`, `contentSize`,
`size`; `offset.x` is 0 and the rows are as wide as the viewport). One effect (`report_scroll`) reads `scroll_y`,
`viewport` and the rows' height (`rows_height`, which follows `rev` and `geo`), so a scroll, a resize and every
relayout reach it, and emits only when the three differ from those reported last, from the first layout on (before
it the viewport is unknown). A component cannot tell whether the app listens to one of its events, so it is emitted
either way, one per frame the view scrolls; the JS side drops an event its host has no `on<Event>` handler for before
converting its data (`nsh-js` `components.rs`, `Components::handled`). `scrollOffset()` reads `scroll_y`. `hunkBounds()` is
`hunk_spans` (each change's rows, placed by `Geometry`: wrapped lines and annotations count, and a collapsed file's
changes have no rows) as `Bounds` across the viewport. `onHunkBoundsChange` reports the same list from a second effect
(`report_hunk_bounds`), which follows `rev`, `geo` and the viewport's width (a memo, so a new height alone does not
recompute it) and emits when the list differs from the one reported last: a change can move while the rows keep
their height (one changed line becoming another), which `onScroll`'s values cannot show. `setScrollOffset` sets
`scroll_y` and scrolls the view without an animation, clamped to the rows, for a thumb that follows the pointer
(`goToHunk` and `scrollToFile`, discrete jumps, animate).

**Lines in view.** `visibleRange()` and `onVisibleRangeChange` give the lines of each side in the viewport, for an
app that decorates only those (a decoration per token of a long file, both sides, is a list too long to cross to the
view). `review::rows_in_view` finds the rows in the viewport with two `Geometry::row_at` searches (rows partly shown
included, a row starting at the bottom edge not; no overscan, as the `Editor`'s `visibleRange`), and
`State::visible_lines` walks only those rows, joining each side's lines into runs of consecutive lines, in a patch's
file lines with its path (`Side::number`, `Files::file_of`): a separator, a hunk header or a file header between rows
breaks the numbering and so the run, and a run never spans hidden lines. A third effect (`report_visible_range`)
follows `scroll_y`, the viewport, the content inset, `rev` and `geo`; it lists the lines only when the rows in view or
the rows themselves changed (the same rows under `rev` and `geo` are the same lines), and emits when they differ from
those reported last, so a scroll within the same rows costs two searches and reports nothing.

`onStatsChange` reports `{ stats }`, a `DiffStats` (`{ added, deleted, hunks }`), once when the view is made and again whenever the
texts are diffed to counts other than those reported last (new props, a hunk kept or reverted), so an app's "+8 −8 ·
5 changes" line follows the props with no ref call. The ref's methods that return a value (`hunks()`, `stats()`) give
Promises in JS, as every component method with a result does (`docs/dev/components.md`).

`DiffView.stats(oldText, newText, options?)` (`#[module] impl DiffView`, as `TextView.parse`) gives the same counts without a view: it runs
`DiffModel::compute_with` and `DiffStats::of`, the code `Dv::stats` uses, so the two cannot differ.

## Highlighting

Each side has its own `editor::highlight::Highlighter` over a rope of its text, the `Editor`'s highlighting pipeline
(`docs/dev/editor.md` "Highlighting"), with the language and its `Syntax` found by `editor::languages::resolve`: the
engine's registered languages and highlighters first, then the built-in ones. The
controller hands both sides' jobs (and guesses, for lines far past the parse) to one blocking thread at a time, up to
1000 lines past each side's last line in view, as the `Editor` does; the syntaxes load in the first job (on
WebAssembly after a frame, from the page). A patch's hunks each have a highlighter per side, in their file's language
(`files::Segment`), whose jobs go out with the others'. Colors are `crate::syntax`'s tokens, as the `Editor`'s and
`TextView`'s code blocks.

Text updates keep the parser and tokens on each side. The controller edits the rope over the changed ranges, using
byte-exact lines regardless of `ignoreWhitespace` for the displayed diff. Tokens travel with unchanged lines, including
those between edits. The parser revisits the changed lines and converges on the old state where it can. A changed
line can show the colors of its retained text until the parser reaches it. Guesses are tied to the text they read,
and the component owns the syntax loading and parsing tasks across prop updates. In a patch, an unchanged segment
at the same index keeps its colors and any parser job.

## Decorations

`decorations` (`DiffDecoration`: the `Editor`'s decoration fields that style text and rows, plus `side` and, for a
patch, `path`) are resolved once, when they or the texts change (`State::resolve_decorations`), into each side's
`Piece`s: one per line a decoration covers, in that side's bytes, sorted by line and on a line outer ones first. A
cell takes its line's pieces with two binary searches, so a decoration per token on a long file costs the rows in view
only. A UTF-16 column becomes a byte through a table of the line last looked up (none for an ASCII line), as the
`Editor`'s `diagnostics::resolve` does. With a patch, a decoration's file lines map onto the joined text through the
file's hunks (`Files::lines` and the side's `numbers`); lines outside its hunks have no pieces. Decorations are not
the `Editor`'s type: `EditorDecoration` has no side, and its fonts, labels and gutter and ruler marks would change rows
`DiffView` measures in columns of one font.

`controller::decorated_spans` cuts a line where tokens, inline changes or pieces begin or end (the sorted merge of the
first two when a line has no pieces). The innermost piece with a `token` replaces the highlighter's; the classes and
styles of the pieces over a span join into its `Look`, outer first. A row's `lineClass` / `lineStyle` draw in a view
behind its text, over the tint. A change of `decorations` bumps `hl_rev`, so only the cells in view are made again.
`highlighting={false}` drops the highlighter's tokens from the cells and stops `load_syntaxes` and
`schedule_highlight`: the texts are not parsed while it is off.

## Parts and their defaults

| Part | Default |
|---|---|
| root | `foreground` text in the font: `fontFamily` (default the theme's `font-mono`, else `monospace`), 13 points, rows of 20 |
| `side` | Each side; in `split` a `border` line between them |
| `gutter` | The numbers, 8 points apart, and the indicator |
| `lineNumber` | Right-aligned, as wide as the widest number, `muted-foreground` |
| `lineNumberAdded` / `lineNumberDeleted` | After `lineNumber` (nothing more by default) |
| `content` | 8 points before and after the text |
| `line` | Every row |
| `lineAdded` / `lineDeleted` | Green (`#16a34a`, `#4ade80` dark) / red (`#dc2626`, `#f87171` dark) at 12 % (with `background`) |
| `filler` | `muted` at 50 % |
| `wordAdded` / `wordDeleted` | The same green / red at 30 % |
| `indicatorAdded` / `indicatorDeleted` | `bars`: a 3 point bar at the gutter's edge; `classic`: `+` / `−` in green / red |
| `separator` | `⋯` and the count (or the hunk header) on `muted`, `muted-foreground`; a press expands the gap |
| `hunkActions` | The box of the app's actions, 8 points from the right of a change's first row |
| `lineSelected` | Over the selected rows of their side, gutter and text: the theme's selection color |
| `annotation` | The box of an annotation, under its line across its side (split) or the view (unified) |
| `addAnnotation` | The box of the add control: the gutter's width, a line tall, the control at its right |
| `fileHeader` | A file's header: `▾` / `▸`, the path (`old → new` when moved), `+n` green and `−n` red on `secondary`, a `border` line below; a press collapses or expands the file |

## Limits

- Widths are columns of the font's `0`: exact for monospaced fonts. Wide characters count as two columns, which fonts
  draw them about as wide as (a little less with a narrow `0`), so a line of them may end short of the box's edge.
- Proportional fonts: a line of glyphs wider than the `0` (`W`, `M`) measures short; an unwrapped one is clipped
  where its side ends.
- Text is shown, not edited: changes revert or keep a hunk at a time.
