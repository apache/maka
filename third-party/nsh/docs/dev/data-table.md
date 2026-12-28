# DataTable

`DataTable` (`nsh/base`, `crates/nsh-base/src/data_table/`) is a table that scrolls both ways over any number of rows
and columns: only the cells in view (and a reach around them) exist as views. Its API follows gpui-component's
`DataTable` (columns, selection of rows, columns or cells, sorting, resizing, moving, fixed columns, loading more,
context menus, keyboard) and is adapted to NSH where that one is not: the rows are data the app hands over (`data`,
`dataStart`, `rowCount`), not a delegate the table calls; sorting is the app's (the table reports the next sort and
draws the one the app sets). It supplies a table's layout, alignment, virtualization and interaction; the app
supplies padding, colors, borders and state feedback through `classes` and `styles`. The user-facing page is
`website/elements/data-table.md`; how each module works inside is in its `//!` docs.

| File | What |
|---|---|
| `mod.rs` | The component: `DataTableProps`, `DataTableEvent`, `DataTableApi` (the ref's methods); the values: `DataTableAlign`, `DataTableSortDirection` (`PropEnum`s), `nsh_base::data_table::ColumnFixed` (`None` / `Left` / `Right`, following GPUI Kit's side naming), `DataTableColumn`, `DataTableColumnGroup`, `DataTableSort`, `DataTableSelection`, `DataTableRange`, `DataTableCell`, ... (`JsObject`s) |
| `parts.rs` | The parts the app styles: one `parts!` list makes `DataTableClasses`, `DataTableStyles` and `DataTablePart` |
| `data.rs` | `DataTableRows`: the rows from JS (arrays, or objects by the columns' keys) or from Rust a typed column at a time (`new`, `texts`, `numbers`, `bools`, as the core's `Rows::from_columns`), each field as a `Cell` |
| `axis.rs` | `Axis`: one axis's real extent against the extent the scroll views get (see "Huge tables") |
| `columns.rs` | `Columns`: the columns' order (a hidden column keeps its place), widths and prefix sums, the fixed ones, finding the column at an x, resizing, moving |
| `selection.rs` | `Selection`, `Selectable` (gpui-component's `rowSelectable`, `columnSelectable`, `cellSelectable`), and `Nav`: what a key moves the selection to |
| `controller.rs` | `Dt` and `State`: props and the ref's work, revisions bindings subscribe to, presses, keys, resizing, moving, fitting, copying |
| `view.rs` | The view, in layers (below) |

## Choosing cell content

A cell is drawn by its column's `renderCell`, else the table's, else shown as native text. In `view.rs`, `cell`
follows the recycled slot's current column (`layout_rev`) with one boolean memo whose `when` picks `cell_content`'s
custom or native path; tables with no renderer anywhere skip it. Native cells get no renderer holder, render key or
`CustomCells` registration, and never call JavaScript. A column's renderer comes from column data
(`Renderer`'s `JsValue`, nsh-core's `Kind::JsData`): JS calls it again for each value, as a prop's function. A
`columns` value decoded again holds new renderers, so its custom cells render again.
`tests/base/data_table.rs` and `tests/compat/cases/base/base-data-table-render.tsx` cover it.

## Layers

The table is a body, a hit layer over it and a header (`view.rs`), from the bottom:

- the *body* receives no pointer and draws the cells of the rows and columns in view, placed where the table last
  scrolled to. Its regions are the row headers, the columns fixed at the start and at the end (which move with the
  rows only) and the scrolling columns between them (which move both ways). Those fixed at the end stand right after
  the scrolling columns while these fit, at the view's end once they overflow it (`Columns::end_left`, as CSS's
  `sticky`). The cells a scroll needs come with the next commit, which moves the body with them;
- the *hit layer* over it is a vertical scroll view of a horizontal one of an empty box of the content's size (no
  shorter than the viewport, so the columns scroll from below the last row, and from the body of a table with no rows; over what the app put in the `empty` slot, which lies above the layer, a wheel
  moves the columns from the slot's box, and over what it put in `loadingView` the rows and the columns; along rows that all show, it is the page's). The
  platforms scroll it as they scroll any scroll view (inertia, scroll bars, wheel, touch; diagonal touchpad scrolls
  move both, and what the table cannot take scrolls the page around it), and its box takes presses,
  hovers and the context menu. It draws nothing but its scroll bars (the platform's indicator, or the built-in
  `Scrollbar` of the app's theme, both the scroll view's own), which lie over the rows' backgrounds this way: with
  the body above, a striped, hovered or selected row would cover the bar.
  On Android the body is a row group and the box no element, so that TalkBack reads the rows as the scroll view's
  content (`rows_read_in_scroll`; [pitfalls](pitfalls.md));
- the *header* above them is interactive: group labels, titles, resize handles and the drop line of a column being moved.

A press on a cell `renderCell` draws is passed on into it first (`Dt::press_with`): the cell's view, registered by
row and column (`CustomCells`), gets `ElementRef::press_at` with the press, and the core presses the innermost view of
the app's there that hears presses, with the commit's layout (`Core::press_target`). Only when none takes it does the
press select and report `onRowPress`. That view gets `onPress`, not press states: the pointer stays on the hit layer.
An input there takes the focus and the caret instead (`Command::FocusInPlace`, then `Command::SetSelectionAt`): the
platform puts the caret where a press on the uncovered input would (the GPUI backend leaves it where the focus put it).
The pointer moving over the body is passed on the same way (`Dt::hover_at`): the cell under it gets
`ElementRef::hover_at`, and the core hovers the app's views there with the last layout (`Core::pass_hovers`), so their
`hover:` classes apply and they hear `onMouseEnter`, `onMouseMove` and `onMouseLeave`; the cell it left, or the hit
layer's `onMouseLeave`, gets `hover_at(None)`. The hovered row's views in every region are projected hovered
(`project_hovered`), so with `classes.row: "group"` the `group-hover:` classes of every cell in it apply. Headless tests
press and hover a view that takes no pointer (the body's) where it is, through the hit layer, as a pointer would
(`Screen::routed_press`, `Screen::hit_pointer`).

The platforms count a press as the next of a row of presses by the place it lands on, a few points from the last press,
and the headless driver by the view: one for the whole body, the hit layer's box. So the table counts its presses itself
(`Dt::clicks_on`): a press is the next of a row only where the press before it landed, on the same cell, row number or
title, and never more than the platform counts it (#5858). `data-table-interactions.test.tsx` presses rows, cells and
titles one after another on a manual clock, through the hit layer as a pointer's presses go, and reads the `clicks` the
table reports.

The fixed-column separator sits above each row background and below its cells, so app-supplied cell borders
remain visible at the fixed boundary.

Rows come from `RowWindow::following` (`window.rs`): the rows and columns in view and a few past each edge. The rows'
and the scrolling columns' origins move by whole device pixels (`region`, `on_pixel`, `view.rs`). The rows and the
scrolling columns are *slots* (`Slots`, `view.rs`): views made once and reused for the items the window brings into
reach, so no view is made or dropped while scrolling, however far, and the cost of a scroll is the cells that change.

`onScroll` and `scrollOffset()` use the body's logical offsets (`Geo.cx`, `Geo.cy`).
`Dt::report` reads the same geometry for visible ranges, content and viewport sizes,
and reports changes even within a single row or column. The sizes cover the scrolling
columns between the fixed ones and the rows below the titles. `scrollToOffset` maps
both coordinates through the same axes as `scrollToRow` and `scrollToColumn`.

## Huge tables

Platforms keep scroll offsets and content sizes in 32-bit floats, so ten million rows cannot be a scroll view's
content. Past `MAX_EXTENT` the scroll view gets a bounded extent and the table maps its offset to the content's
(`Axis`, `Anchor` in the table's code), so what is drawn is exact at any size, the scroll bar still spans the content
and offsets the table scrolls to (`scrollToRow`, revealing the selection) land on the row. The columns work the same
way on the horizontal axis. On touch devices drags move the content one to one. Web desktop wheels and keys also
follow a local anchor, so a small input is independent of the table's size. Explicit web desktop drags span the
full content from the point where they start; releasing the drag restores local following without moving the rows.
Native desktop wheels would move a scaled table several times as far as the fingers, so there, and only there, the
table takes the wheel itself (`Dt::pan_by_wheel`); the page around such a table does not scroll from over it.
At rest the invisible hit layer recenters to where its scrollbar represents the content, keeping one-to-one scroll
room near the top and bottom edges so a reverse gesture does not accelerate into the end. On the desktops dragging
the bar reaches the whole content.

For a scaled vertical axis on web desktop, the visible bar belongs to a separate bounded scroll view whose offset
is proportional to the logical content position. Recentering the hit layer therefore leaves the visible thumb
unchanged. Dragging that bar maps back to the logical position; wheel input over its band still moves by the input's
distance. The hit layer's own vertical indicator is hidden in this case.

In a terminal a body row is one Cell, whatever `rowHeight` is (`terminal::row_height`): rows on another step
would land on the Cell grid unevenly. So is a title row, whatever `headerHeight` is: the titles stand apart by their
band and type, right over the first row (a face is its fill or its line, so a row for their rule would be blank). A
title's sort is one glyph there (`▲`, `▼`, a faint `↕` unsorted, the sort parts' own), and its column's resize handle
draws no line until the pointer is on it (`PointerOnly`), so columns stand apart by their spaces.

## Columns' own classes, fitting, bounce

A column's `cellClass` and `headerClass` come after the part's classes (`column_parts`, `view.rs`), and a
`cellClasses` entry for that cell comes after those. Two presses of a
resize handle that moved less than `MOVE_SLOP`, within `DOUBLE_PRESS` (400 ms), fit the column (`Dt::resize_end`).
`bounces` sets the bounce of both scroll views.

A resize handle supplies its hit band and a one-point indicator part. The app colors that part as its column
separator; leaving the title's right border unset gives it one line. `headerContent` styles the layout row of the
label and sort button (for example, their gap), and `headerCellDragging` supplies drag feedback. `examples/nsh-gallery-ui/data-table.ts` supplies the gallery and website demos'
8-point cell padding, 8 points before a title and 4 after its sort button, with a 4-point gap before the button.
Its columns set `fitPadding: 16` for this app-owned spacing; fits add this to the widest title or cell text.

`Columns` keeps each column's *base* width (its spec's, or what a drag, a fit or the app set) apart from the width it
shows: the base plus its share of the room the columns leave free (`grow`, `Columns::grow`), given in whole points so
they fill the room exactly. `Dt::sync_room` gives it the room (the viewport less the row header and a terminal's bar)
whenever that changes; a layout with no area (`display: none` around the table) changes neither, so a hidden table
keeps its rows and shows them again as they were. A width set by a drag, `setColumnWidth` or `fitColumn` settles the column: it keeps that width
and no longer grows. `autoFit` measures as `fitColumn` does and sets the base without settling or reporting, once
per column. `Columns::updated` carries the bases, the settled and the fitted columns over by key.
Changes to the columns, data, data start or row count try the full sample for each pending column. If it has no
text, `Dt::report` checks only rows entering the view on scroll. The first text in those rows triggers a fit of
the full sample, so a short value at the far edge of the sample cannot set the width as it scrolls into range.
Settled columns never auto-fit.
Native cells and column fits fold runs of mandatory line breaks (`TextLineBreak::is_mandatory`) into spaces.
`copy`, `dump` and `renderCell` read the original text.

## Updating columns

`Columns::updated` matches widths by key. If the key sequence changed, it uses the new definition order within
each fixed zone; otherwise it keeps the user's moves, including when titles or visibility change. `onColumnMove`
reports visible positions but includes hidden keys in `order`. To reset or restore an order after a drag, the app
keeps `columns` in sync with that event: passing the previous input sequence again does not move columns.

The header window lists definition indexes, not column identities. A retained index can point at a different
key. Its title and controls are rebuilt when the key, title, alignment, sortability or resize setting changes,
not for width changes alone. The texts of native cells follow `Dt::columns_rev`, which moves when the sequence of
keys changes: hovers, selections and width drags read no text again, nor do widths the app writes back.

## Hidden columns

`DataTableColumn.hidden` leaves a column out of the layout: no title, cells or width, so it cannot be pressed,
selected, resized or moved, and dumps and copies leave it out. `Columns` keeps every definition in a model order
(`all`, `columns.rs`) and shows the visible ones in display order, so a hidden column keeps its base width, settled
state and place and comes back where it was when shown again; `columnWidths` still reports its width, by definition
index. Hidden columns are not counted in the table's width or the room that `grow` shares, so hiding one widens
those that grow. A selection whose column hides is cleared, and the table rejects a ref `select` that names a
hidden column, logged as a `DataTable.select` warning. Group spans count the columns shown, so an app that hides a
column inside a group adjusts that group's `span`.

## Data

The app holds as many rows as it likes: `rowCount` is the table's length and `data` holds the rows from `dataStart`.
`onVisibleRowsChange` reports the rows in view, so the app serves the page around them; rows outside `data` show as
empty until it arrives. The demo in the gallery (`DataTableDemo.tsx`) serves a million stocks of sixty columns in pages
of 120 rows, formatting only the rows a new page brings.

A range copy reads the supplied rows directly in display column order and writes empty fields for unloaded values.
A rectangle uses the same 100,000-row limit as a column copy. It copies every selected column in each of the
first 100,000 rows of the range.

## Live data

Rises and falls take their colors natively: a column's `positiveClass` / `negativeClass` apply to the cells whose
number is above / below zero, or whose text starts with `+` / `-` (`Cell::sign`), with no call into JS per cell. The
gallery's demo ticks as gpui-component's data table story does: every 33 ms a third of the rows of the page held move
and only those are formatted again, so a tick over the million stocks costs what is on screen. The stocks it does not
show keep the quote they opened with, computed from their id.

## Performance

Headless, debug build, the gallery's demo (`nsh test examples/gallery/App.tsx --trace`, 390 × 844): a scroll frame
that crosses no row commits 4 mount items in ~1.2 ms; one that crosses a few rows (10 points of scroll bar, three rows
of the scaled million) ~35–50 items in ~2 ms, with no views made (before the slots: ~2000 items in ~14 ms, every row
of the window rebuilt; with a window jumping a viewport and a half ahead, ~340 items at each jump). On a Pixel 10 Pro
(release, scripted swipes) the table holds ~870 views instead of ~2350, commits take 3 ms at the median and 7 ms at
the 90th percentile, and no frame misses its deadline. A tick commits ~33 items in a median 1.7 ms (at most 2.7 ms); scrolling while it ticks, a frame with a
tick ~44 items in ~3 ms. Before the origins moved in whole points, a scroll frame at a fraction sent ~470 items: every
cell text's frame.

In a GTK window (`nsh test examples/gallery/App.tsx --target linux --fps`, release, 144 Hz): scrolling the million
rows holds 144 of 144 frames, ~2.2 ms a frame on average, none over budget; wheeling the horizontal bar 110–118 frames
a second, ~2 ms a frame, 1–2 % over budget; the ticks redraw at their rate (30 frames a second at 33 ms), ~2 ms a
frame, and scrolling while they tick holds 143 of 144 frames, ~3 ms a frame.

## Keyboard focus

The table is one stop of Tab, as gpui-component's (a `tab_stop` focus handle): its hit layer's content box, whose
`onFocus` / `onBlur` set the table's focus (`Dt::set_focus`), which binds its keys; its rows, titles and sort buttons
are `focusable(false)`, and so are its columns' resize handles in a terminal, where a lone `ResizeHandle` is a stop
(`PointerOnly`, provided around them: resizing is the mouse's, as gpui-component's). While it has the keyboard Tab and Shift+Tab move the selection when cells select, along the row and on to the next
(or previous) row as a spreadsheet's (`Nav::tab`, which `loopSelection` does not wrap); past the last cell, before the
first, and with only rows or columns selectable they are not bound (`Dt::tab_edges`) and move the focus out,
WAI-ARIA's grid. Escape clears the selection, then gives the keyboard back and blurs the hit layer, so
`focus-within:` styles follow; Enter /
Return activates the selection's row (`onRowActivate`), or sorts a selected sortable column as its sort button does
(Space too), bound like a list's (`for_focus`) and not while a
text input edits or a control inside the table has the focus; a terminal binds them the same (`docs/dev/tui.md`
"Interaction"). A press,
`focus()` and `blur()` set the same flag. Tab stops at pressables and `focusable(true)` views on macOS and the web
(`ViewProps::focus_stop`).

### App-owned selection checkboxes

No additional component API is needed to keep selection checkboxes out of Tab.
`Checkbox` already inherits `ComponentHostProps.focusable` in TSX and
`ComponentBuilder::focusable` in Rust. These override its root's focus stop,
without changing the root's press handler or accessibility state. Do not add a
second `CheckboxProps.focusable` or change the default for standalone checkboxes.

TSX can observe the table's subtree through inherited `onFocusIn` / `onFocusOut`.
Rust can watch an enclosing view's `ElementRef::on_focus_in` / `on_focus_out`.
An app effect can bind Space while that subtree has focus and `selection` is a
row alone. Use `When::NotEditing`, `for_focus: true` and
`over_focused: OverFocused::Always`: the override is needed because the table
already binds Space for sorting. Removing the binding when no row is selected
preserves Space on a selected column, Enter activation and Escape's two stages.
The checked-row set and select-all policy remain app-owned.

Focus-in/out tracks a subtree, not solely the hit layer. A composition with
other focusable cell controls must suspend its row binding while those controls
have focus; `NotEditing` protects text inputs but not buttons. The user-facing
[example](../../website/elements/data-table.md#checkboxes-and-the-keyboard)
uses only selection checkboxes in its cells.

`crates/nsh-base/tests/base/data_table_keyboard.rs` covers the Rust composition headless,
including Tab/Shift+Tab, row checking, default Checkbox activation, pointer
presses, input isolation, Escape and column sorting. The TSX counterpart is
`tests/compat/cases/macos/base-data-table-keyboard.tsx`, with steps in `script.txt`.

## Compared with gpui-component

The API is gpui-component's `DataTable` / `TableState` / `TableDelegate` as data: the delegate's methods are props
(`columns`, `data`, `rowCount`, `renderCell`, `renderHeaderCell`, `groups`, `empty`, `loadingView`), its callbacks
events (`onSortChange` for `perform_sort`, `onColumnMove` for `move_column`, `onLoadMore`, `onVisibleRowsChange`,
`onVisibleColumnsChange`, `onContextMenu` for `context_menu`, whose menu is the app's `Menu`), and `TableState`'s
methods the ref's. Deliberate differences:

- The sort cycle is unsorted, ascending, descending (gpui-component's starts descending): the order users expect.
- `onColumnResize` reports the column's key and width at every step of a drag (gpui-component sends every width,
  keyless, once at the end).
- `onLoadMore` fires once until the number of rows changes, as `List`'s, and waits while `loading` (gpui-component's `load_more` comes again on
  every range change, for the delegate to guard).
- One `onSelectionChange` with `{ selection }`, a `{ row?, column? }` or `null`, replaces `SelectRow` / `SelectColumn` / `SelectCell` /
  `ClearSelection`; the arrow keys skip columns that do not select (gpui-component's land on them).
- No strings and no fixed look: the empty and loading slots are the app's, and every part (the sort button
  among them) takes the app's classes for its appearance (gpui-component draws an inbox icon, a skeleton
  and a translated "Sort by" label).
- `onRowPress` and `onColumnPress` are where an app keeps its own selection of several rows, cells or columns.
  With `selectOnModifierPress` false, a press with Shift or the secondary modifier leaves the table's selection,
  on a row, a cell or a title. `cellClasses` paints one cell by its data row and column index, after the part's
  classes and the column's `cellClass`, and the text stays the table's. A column's `headerClass` and `cellClass`
  paint that column. `rowClasses`, data beside `data`, is the per-row look without a call into JS per row.
- A column's `hidden` leaves it out of the table while keeping its definition, width and place; gpui-component has
  no column visibility.
- A fit measures the cells' texts natively; `fitPadding` adds what the app's drawing adds to them (gpui-component
  asks its delegate to measure).
