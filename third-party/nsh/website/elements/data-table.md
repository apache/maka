---
title: DataTable
description: "The DataTable component: a table of rows and columns that scrolls both ways over any number of either, with columns that hide, fix, resize, move and sort, row, column and cell selection, rows the app serves a page at a time, group labels, keyboard navigation and cells the app draws."
group: base
demo: el-data-table
---

# DataTable

`DataTable` shows rows and columns as a spreadsheet does and scrolls both ways over any number of either. Only the
cells in view are made, so a table of a million rows and ten thousand columns scrolls as a small one does. Rows,
columns or cells select, with the pointer and the keyboard; columns have fixed widths, resize with a drag of their
edge, move with a drag of their title, stay at the left or the right while the others scroll, and sort. Titles can sit under group
labels, and a cell or a title can be drawn by the app.

`DataTable` supplies layout, alignment, virtualization and interaction. The app gives its parts their padding,
colors, borders and selection feedback through `classes` and `styles`. Rust makes one with
`nsh_base::data_table()`, TSX with `<DataTable>` from `nsh/base`.

```tsx tabs
import { mount } from "nsh";
import { DataTable, type DataTableColumn } from "nsh/base";
import { Window } from "nsh/desktop";

const columns: DataTableColumn[] = [
  { key: "name", title: "Name", width: 160, sortable: true },
  { key: "city", title: "City", width: 120 },
  { key: "score", title: "Score", width: 90, align: "end" },
];

const rows = [
  { name: "Ada", city: "Oslo", score: 91 },
  { name: "Grace", city: "Lima", score: 87 },
  { name: "Linus", city: "Kyoto", score: 78 },
];

function App() {
  return <DataTable columns={columns} data={rows} class="flex-1" />;
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
```

```rust tabs
use nsh_base::{DataTableColumn, data_table};
use nsh_core::prelude::*;

fn column(key: &str, title: &str) -> DataTableColumn {
    let mut column = DataTableColumn::default();
    column.key = key.into();
    column.title = Some(title.into());
    column
}

fn table() -> impl IntoElement {
    data_table()
        .columns(vec![column("name", "Name"), column("city", "City")])
        .flex_1()
}
```

The table fills the box the app gives it (`flex-1`, a height) and scrolls inside: vertically through the rows and
sideways through the columns, with scroll bars (`scrollbar={false}` hides them, `bounces={false}` stops the bounce at the ends where a platform has one).

## Rows and columns

`data` is the rows: objects whose fields the columns' `key`s name, or arrays the columns index by position. Numbers,
booleans and strings show as text. Rust gives the rows a field at a time, each of one type:
`DataTableRows::new(2).texts("symbol", ["AAPL", "MSFT"]).numbers("change", [1.2, -0.4])`. A column is a
`DataTableColumn`:

| Field | Description |
|---|---|
| `key` | Who it is, unique among the columns: the field of the rows its cells show, and the name that events and the ref use. |
| `title` | The text of its title. Default its `key`. |
| `width` | Its width, in points. Default `120`. |
| `minWidth`, `maxWidth` | The narrowest and widest a drag or a fit makes it. Default `20` and `1200`. |
| `fitPadding` | Extra room for the app's padding, icons or badges, added to the widest title or cell text when fitting the column. |
| `grow` | Its share of the width the columns leave free in the table, added to its width (see [Filling the width](#filling-the-width)). Default none. |
| `autoFit` | Fits it to its widest text and title once the table first has text for it (see [Filling the width](#filling-the-width)). Default `false`. |
| `align` | `"start"` (the default), `"center"` or `"end"`, for numbers. Cells and title alike. |
| `sortable` | Its title has a sort button that asks for a sort (see [Sorting](#sorting)). |
| `fixed` | Where it stays while the other columns scroll under it: `true` or `"left"` at the left, leading the others; `"right"` at the right, after them (right after the scrolling columns while they fit, at the table's right edge once they overflow it). Fixed columns keep their order. |
| `resizable`, `movable` | Whether a drag of its edge resizes it and a drag of its title moves it. Default the table's `resizableColumns` and `movableColumns`. |
| `selectable` | Whether presses and keys can select the column or its cells. A column of buttons or checkboxes sets `false`. Default `true`. |
| `renderCell` | Draws the column's cells with the app's own content, in place of the table's `renderCell`: `(cell: DataTableCell) => JSX.Element`. A column with neither shows its text natively. |
| `hidden` | Leaves the column out: no title, cells or width, and no part in selection. Its width and place stay, so showing it again restores them (`columnWidths()` still reports its width); group spans count the columns shown. Default `false`. |
| `cellClass` | Classes of the column's cells, after the `cell` part's: paddings or alignment of one column. |
| `headerClass` | Classes of the column's title, after the `headerCell` part's. |
| `positiveClass` | Classes of the column's cells that hold a rise: a number above zero, or a text starting with `+`. |
| `negativeClass` | Classes of the column's cells that hold a fall: a number below zero, or a text starting with `-`. |

`rowHeight` is the height of a body row (default `32`) and `headerHeight` the height of a title row (default the row
height). `rowHeader` adds a column of row numbers at the left, which selects rows. `stripe` gives the odd rows the
`rowOdd` part.

### Group labels

`groups` puts labels above the columns, the lowest level first. Each level is a list of `{ label, span }` whose spans
add up to the number of columns, or of the level below. A hidden column takes no span: the spans count the columns
shown.

```tsx
<DataTable
  columns={columns}
  data={rows}
  groups={[
    [{ label: "Person", span: 2 }, { label: "Result", span: 1 }],
  ]}
  class="flex-1"
/>
```

## Any number of rows

The table asks for rows by position, and the app serves them. `rowCount` is the total number of rows, `data` the rows
the app holds, and `dataStart` the position of the first of them. Rows outside `data` are empty until the app supplies
them. `onVisibleRowsChange` reports the rows in view, `{ range: { start, end } }`, at every scroll step, and is the place to fetch
the page around them.

```tsx
const ROWS = 1_000_000;
const page = signal({ start: 0, rows: load(0) });

<DataTable
  columns={columns}
  data={page().rows}
  dataStart={page().start}
  rowCount={ROWS}
  onVisibleRowsChange={({ range: { start, end } }) => {
    // Keep the rows in view inside the page held.
    const held = page();
    if (start < held.start || end > held.start + held.rows.length) {
      const first = Math.max(0, start - 200);
      page.set({ start: first, rows: load(first) });
    }
  }}
  class="flex-1"
/>
```

For a list that grows at its end, set `hasMore`: `onLoadMore` fires when the rows in view come within
`loadMoreThreshold` (default `20`) of the last. It fires once, and again only after the number of rows changes: a load
that fails is not repeated, and other rows, exactly as many as before, do not make it fire again. While `loading` is true it waits, and the `loadingView`
slot shows over the rows, which still scroll, and take presses where it draws nothing. The `empty` slot shows when
there are no rows.

Past a few million points of content the scroll bars span a scaled range, so a million rows still scroll to every row.

## Selection

Three switches decide what a press selects, as in gpui-component:

| Prop | A press selects | `selection` |
|---|---|---|
| `rowSelectable` (default `true`) | A row: any of its cells, or its row header | `{ row }` |
| `columnSelectable` (default `true`) | A column: its title | `{ column }` |
| `cellSelectable` (default `false`) | A cell; the row header (shown by default with it) selects rows | `{ row, column }` |

With `cellSelectable` and the row header hidden (`rowHeader={false}`), pressing the selected cell again selects its
row. While `selectOnModifierPress` is true (the default), a press with Shift or the platform's command key held
selects the row, cell or title, as a press without the key does. An app that keeps its own selection of several rows,
cells or columns sets it false: the table keeps the selection it had, and the press is reported. `onRowPress` reports
every press of the body, with its row, the column under the pointer, the clicks in a row and the modifier keys held.
Presses count up only on the same cell or row number: a press of another row right after one is a single press, not a
double press. `onColumnPress` reports a press of a title the same way
(`{ column, clicks, shift, control, alt, platform }`), including a column whose `selectable` is false. The sort
button reports `onSortChange`, and a drag that moved the column reports `onColumnMove`.

`cellClasses` lists classes for individual cells, each by its data row and its index among `columns` (the same
numbers `onRowPress` reports), drawn after the part's classes and the column's `cellClass`. The cell's text stays
the table's. A column the app selected takes its look from that column's `headerClass` and `cellClass`. Press and
keyboard selection skip columns with `selectable: false`, and pressing their titles still reports `onColumnPress`.
A whole row includes those columns.

```tsx
<DataTable
  columns={columns.map((column, i) =>
    pickedColumns.includes(i)
      ? { ...column, headerClass: "bg-primary/10", cellClass: "bg-primary/10" }
      : column,
  )}
  data={rows}
  rowSelectable={false}
  columnSelectable={false}
  cellSelectable={false}
  selectOnModifierPress={false}
  cellClasses={pickedCells.map((cell) => ({ ...cell, class: "bg-primary/15" }))}
  onRowPress={(event) => pickCell(event)}
  onColumnPress={(event) => pickColumn(event)}
  class="flex-1"
/>
```

The arrow keys, Escape and `copy()` keep acting on the table's own selection. The app copies a set it keeps from its
own data.

Rows count from 0 in the data, and a column is its index among `columns`, whatever order the user moved them to.
`onSelectionChange` reports what the user selected (`null` for nothing). The `selection` prop sets the selection from
the app, and going from a selection to `null` clears it; leave it unset and the table keeps it. `onDoublePress`
reports a row, a cell or a title pressed twice in a row, and `onContextMenu` a secondary or long press with the point
to open the app's [`Menu`](./menu.md) at. Both name the cell under the pointer (its `row` and `column`), a row's
number (`row` only) or a title (`column` only). Until the next press, the cell a menu was asked for has the
`cellActive` part, or its row the `rowActive` part where cells do not select.

Screen readers get a grid (named by `accessibilityLabel`) whose header and body rows hold their group labels,
column headers and cells, the selected ones said to be selected.

### Dragging a range of cells

Enable both `cellSelectable` and `cellRangeSelectable` to drag a rectangle with the mouse. Hold Shift to extend
from the previous anchor, with a press or with the arrow keys, Page Up, Page Down, Home and End. The table scrolls when the pointer reaches an edge during a drag.
`selectOnModifierPress={false}` still leaves modified presses to the app.

`onSelectionChange` and the ref's `selection()` report `{ row, column, range: { start, end, active? } }`.
The range includes both endpoints, each a zero-based data row and column definition index. The columns between
them follow their order on screen, including any `selectable: false` columns the range spans. A mouse-selected
range starts and ends in selectable columns. `active` defaults to `start`, and the outer `row` and `column` name
that active cell. Set a range through `selection` or `select()`. Arrow keys move from the active cell.

The copy shortcut and `copy()` copy up to the first 100,000 rows of the rectangle. Each copied row includes
every selected column in displayed order. Tabs separate cells and line breaks separate rows. In a multi-cell range, text containing tabs, line breaks or quotes is quoted for pasting
into a spreadsheet. Copy uses the table's supplied `data`, including cells outside the viewport. Missing values
are empty fields.

Style the range with `selectionFill` and `selectionOutline`. The table uses `rowHeaderHighlighted` and
`headerCellSelected` on the row and column headers within the range.

## Keyboard

Pressing the table, or reaching it with Tab (macOS, the web), gives it the keyboard until another press, the focus
moving elsewhere or `blur()`; `focus()` gives it from the app. The table is one stop of Tab: when cells select, Tab moves
through them and leaves the table after the last one (Shift+Tab before the first); otherwise Tab moves on out of the
table. Escape gives the keyboard and the focus back. Its columns' resize handles take the pointer only, in a terminal too, where a handle shows its line while the pointer is on it and a title's sort is one glyph (`▲`, `▼`, `↕` unsorted).

| Keys | What they do |
|---|---|
| Arrow keys | Move the selection by a row, a column or a cell, scrolling it into view. |
| Tab, Shift+Tab | With cells selectable, move to the next or the previous cell, on to the next or previous row; past the ends, and otherwise, move the focus out of the table. |
| Page Up, Page Down | Move by a page of rows. |
| Home, End | Move to the first or the last. |
| Shift with the keys above | With `cellRangeSelectable`, move the far end of a cell range and keep its start, scrolling that end into view; the end stops at the table's edges. |
| Enter, Return | Activates the focused row (`onRowActivate({ row })`), unless an input or a control inside the table takes the key. |
| Escape | Clears the selection, then gives the keyboard and the focus back. |
| Copy shortcut | Puts the selection's text on the clipboard (`copy()`). |

`loopSelection` (default `true`) makes the arrow keys go around the ends.

### Checkboxes and the keyboard

For an app-owned set of checked rows, keep it separate from `selection`, the
table's keyboard cursor. Give selection checkboxes in `renderCell` and
`renderHeaderCell` `focusable={false}` (Rust: `.focusable(false)`). This inherited
host prop removes their separate Tab stops while keeping pointer presses and
accessibility. The table's own Tab navigation stays unchanged.

Use the inherited `onFocusIn` and `onFocusOut` to scope an app binding to this
table. They follow focus within the whole component, including its hit layer.
This example checks a row with Space and keeps Enter for `onRowActivate`:

```tsx
import { Text, effect, keymap, signal } from "nsh";
import { Checkbox, DataTable, type DataTableSelection } from "nsh/base";

function CheckedRows() {
  const checked = signal([false, false]);
  const cursor = signal<DataTableSelection | null>(null);
  const within = signal(false);
  effect(() => {
    const selected = cursor();
    if (within() && selected?.row !== undefined && selected.column === undefined) {
      const row = selected.row;
      keymap.bind("space", () => {
        checked.set(checked().map((value, index) => index === row ? !value : value));
      }, { when: "notEditing", forFocus: true, overFocused: true });
    }
  });
  return (
    <DataTable
      style={{ height: 160 }}
      rowHeader={false}
      columns={[
        { key: "check", width: 80, selectable: false },
        { key: "name", title: "Name", width: 120 },
      ]}
      data={[{ name: "Pear" }, { name: "Apple" }]}
      onSelectionChange={({ selection }) => cursor.set(selection)}
      onFocusIn={() => within.set(true)}
      onFocusOut={() => within.set(false)}
      renderCell={(cell) => cell.key === "check" ? (
        <Checkbox
          focusable={false}
          accessibilityLabel={`Check row ${cell.row + 1}`}
          checked={checked()[cell.row]}
          onChange={({ checked: value }) => checked.set(checked().map((old, index) => index === cell.row ? value : old))}
        ><Text>Check</Text></Checkbox>
      ) : <Text>{cell.text}</Text>}
    />
  );
}
```

Bindings made inside `effect` go away when its condition changes. `overFocused`
takes precedence over the table's existing Space binding. Bind only for a row
cursor, so a selected column keeps Space-to-sort. With no selected row, Space
checks nothing. `when: "notEditing"` leaves text input alone.

This example's only cell controls are selection checkboxes. Focus-in/out describes
the subtree, not exclusively the table's cursor. If you add other focusable cell
controls, track their focus too and suspend the row binding while they have it.
Keep checked state by domain ID across sorting, and account for `dataStart` when
only a page is loaded. A header's select-all action remains the app's.

In Rust, watch an enclosing view's `ElementRef::on_focus_in` / `on_focus_out`.
Use `on_key_with("space", KeyOptions { when: When::NotEditing, for_focus: true,
over_focused: OverFocused::Always, ..Default::default() }, handler)` inside an
`effect` with the same focus and row-cursor conditions.

## Sorting

A `sortable` column has a sort button at the end of its title, a small ghost button dimmed while the column is unsorted. Pressing it reports the next sort (`{ key, direction }`) in the cycle of unsorted,
ascending, descending and unsorted again, with `onSortChange({ sort })` (`null` to clear). The table does
not reorder the rows: the app sorts its data, or asks its server for rows in the new order, and sets `sort` so the
title shows it. Because the app owns the order, sorting works the same over a million rows the app never holds.

```tsx
<DataTable
  columns={columns}
  data={rows()}
  sort={sort()}
  onSortChange={({ sort: next }) => {
    sort.set(next ?? undefined);
    rows.set(sorted(people, next));
  }}
  class="flex-1"
/>
```

## Resizing and moving columns

A drag of a column's trailing edge resizes it within its `minWidth` and `maxWidth`, and `onColumnResize({ key, width })`
reports every step. Pressing the edge twice in a row fits the column to its widest text and title. A drag of a title moves the column, and a line shows where it will drop; `onColumnMove` reports
`{ key, from, to, order }`, with `order` containing every column's `key` in its current order, hidden columns included. Fixed columns stay among
the ones fixed at their side. `resizableColumns` and `movableColumns` turn both off for the table, and a column's `resizable` and
`movable` win over them.

Changing the order of the keys in `columns` moves the columns within each fixed zone. Widths, titles, sort buttons and resize handles follow their keys.
With the same key sequence, edits such as renaming or hiding a column keep the user's moves. To reset or restore
an order after a drag, keep `columns` in sync by reordering its definitions to match `event.order` in `onColumnMove`;
passing the same key sequence again does not reset the table.

## Filling the width

Columns whose content the app does not know in advance (a query's results, a file's fields) take their width from it
and from the table. Like `fitColumn`, `autoFit` measures the rows in view and up to 500 rows on either side.
If those rows have no text for the column, it keeps its `width`. When you scroll text into view or new data adds
text to that range, the column fits its title and the widest text in the full range. It fits once per `key`:
further scrolling and live updates leave that width alone. A column with a new key fits when its rows come.

While the columns are narrower than the table, the width they leave free goes to the columns with a `grow`, in
proportion to it, as CSS's `flex-grow`: on top of their width (or the width they fitted), each up to its `maxWidth`.
The shares follow the table's width; once the columns are wider than the table, none grows and the table scrolls. A
column the user resizes, or whose width the app sets (`setColumnWidth`, `fitColumn`), keeps that width and no longer
grows. Growing and fitting by themselves report no `onColumnResize`; `columnWidths()` gives the widths shown.

```tsx
<DataTable
  columns={result.columns.map((name, i) => ({
    key: `${result.id}:${i}`,
    title: name,
    align: numeric[i] ? "end" : "start",
    autoFit: true,
    grow: numeric[i] ? 0 : 1,
  }))}
  data={result.rows}
  class="flex-1"
/>
```

## Live data

A quote table changes many times a second. The app formats the rows in view and a reach around them (it knows them
from `onVisibleRowsChange`) and hands those over as `data` from `dataStart`, so an update costs what is on screen,
whatever the number of rows. Rises and falls take their colors from the column's `positiveClass` and `negativeClass`,
applied natively to the cells whose value is above or below zero (or whose text starts with `+` or `-`).

```tsx
const tone = { positiveClass: "text-green-600", negativeClass: "text-red-600" };
const columns: DataTableColumn[] = [
  { key: "symbol", title: "Symbol", fixed: true },
  { key: "price", title: "Price", align: "end", sortable: true },
  { key: "change", title: "Chg%", align: "end", ...tone },
];
```

Rows and columns are slots the table makes once and keeps: scrolling gives them other rows and columns to show, so a
scroll, however long, changes texts and places only.

## Drawing cells and titles

Native text cells show a run of line breaks as a space, including Unicode line and paragraph separators.
`autoFit` and `fitColumn` measure that single line. `copy`, `dump` and `renderCell` keep the original text.

`renderCell` draws the cells of the app's own where a column is not just text (a badge, a button). It is called for the
cells in view only, with a `DataTableCell`: `row`, `column`, `key`, `text` (the original cell text) and `selected`.
The app looks up its own data by `row`: a cell in view is drawn again when any field of its row changes, those no
column shows included. The views it draws take presses and the pointer as views outside the table do:
`onPress`, `hover:` classes, `onMouseEnter` / `onMouseMove` / `onMouseLeave`, and with `classes.row` set to `"group"`
the `group-hover:` classes of the row under the pointer. `renderHeaderCell` draws a title across its cell, told a `DataTableHeaderCell`:
`column`, `key`, `title`, `sort` (the direction, or none) and `selected`.

```tsx
const status: DataTableColumn = {
  key: "status",
  title: "Status",
  renderCell: (cell) => (
    <View class={cell.text === "open" ? "rounded bg-green-500/20 px-2" : "rounded bg-muted px-2"}>
      <Text class="text-xs">{cell.text}</Text>
    </View>
  ),
};

<DataTable columns={[...columns, status]} data={rows()} class="flex-1" />
```

A column's own `renderCell` draws only that column; the other columns keep their native text, alignment, font and
sign classes, and never call JavaScript. The table's `renderCell` draws the cells of every column without one of its
own. In Rust, set `column.render_cell = Some(Renderer::new(|cell: &DataTableCell| ...))`. Fitting, copying and
`dump()` use the cell text, not what a renderer draws.

A view with `onPress` in a cell (a copy button) gets the presses on it, and the table then neither selects the row nor
reports `onRowPress`; a press elsewhere in the cell selects as usual. Such a view gets `onPress`, without hover or
pressed styles.

`fontFamily` and `fontSize` (default `14`) set the font of the cells, which the table also measures texts in to fit
columns.

## The ref

`ref` gives a `DataTableRef`. A method given a row, a column or a column key the table does not have changes nothing
and logs a warning naming the method and the value; `fitColumn` rejects with a `TypeError` for an unknown key.

| Method | Description |
|---|---|
| `scrollOffset()` | Returns a `Promise<Point>`. Use `await table.scrollOffset()` to read `{ x, y }` in points. |
| `scrollToOffset({ x, y }, animated?)` | Scrolls to the given offset, clamped to the scroll range. Animation defaults to off. |
| `scrollToRow(row, animated?)` | Scrolls a row into view. |
| `scrollToColumn(key, animated?)` | Scrolls a column into view. |
| `selection()` | What is selected, `null` for nothing. |
| `select(selection)` | Selects (`null`: nothing) and brings it into view, without `onSelectionChange`. |
| `visibleRows()`, `visibleColumns()` | The rows and the scrolling columns in view, as `{ start, end }` (`end` excluded). |
| `columnWidths()` | The widths now, in the order of `columns`. |
| `setColumnWidth(key, width)` | Sets a column's width, within its limits. |
| `fitColumn(key)` | Sets a column as wide as its widest text and its title need, among the rows in view and up to a thousand more around them. It returns the width. |
| `dump(start?, end?)` | The texts of the rows given (default all those held) and of the titles, as shown: `{ headers, rows }`, for export. |
| `copy()` | Puts the selection's text on the clipboard. Tabs separate columns and line breaks separate rows. |
| `focus()`, `blur()` | Gives the keyboard to the table or takes it. |
| `menuTarget()`, `clearMenuTarget()` | What the last context menu was asked for at (`{ row?, column? }`, marked by `cellActive` / `rowActive`), and dropping that mark when the app's menu closes. |

## Styling the parts

`class` and `style` style the table's box. `classes` takes Tailwind classes by part and `styles` inline styles by part;
parts provide the table's structure and alignment; their classes supply the appearance, and `styles` win over classes.

```tsx
<DataTable
  columns={columns}
  data={rows()}
  stripe
  class="flex-1 rounded-lg border border-border"
  classes={{
    header: "bg-secondary",
    headerCell: "pl-2 pr-1",
    headerContent: "gap-1",
    cell: "px-2",
    resizeHandle: "bg-border group-hover:bg-primary",
    sortAscending: "text-muted-foreground opacity-60 selected:text-foreground selected:opacity-100",
    sortDescending: "text-muted-foreground opacity-60 selected:text-foreground selected:opacity-100",
    rowSelected: "bg-primary/10",
    rowHover: "bg-muted/50",
    fixedEdge: "bg-border",
  }}
/>
```

| Part | What it is |
|---|---|
| `root` | The table's box: its border, radius and background |
| `header` | The header across the table, its rows of group labels and titles |
| `groupCell` | A group label above the columns it spans |
| `headerCell` | Every column's title cell |
| `headerContent` | The label and sort button's layout row; set their gap here |
| `headerCellDragging` | The dragged title, after `headerCell` |
| `headerCellSorted` | The title of the column the table is sorted by, after `headerCell` |
| `headerCellSelected` | The title of the selected column or one within the selected range, after `headerCell` |
| `sortIndicator` | The sort button of a sortable column |
| `sortAscending`, `sortDescending` | Its two chevrons; `selected:` applies to the sorted direction |
| `resizeHandle` | The line at a column's trailing edge that a drag resizes |
| `moveIndicator` | The line where a dragged column will drop |
| `row` | Every body row |
| `rowOdd` | The odd rows, after `row` (`stripe`) |
| `rowHover` | The row the pointer is over, after `row` |
| `rowSelected` | The selected row, after `row` |
| `rowActive` | The row a context menu was asked for where cells do not select, until the next press, after `row` |
| `cell` | Every body cell |
| `cellSelected` | The selected cell, after `cell` |
| `cellActive` | The cell a context menu was asked for, until the next press, after `cell` |
| `cellColumnSelected` | The cells of the selected column, after `cell` |
| `rowHeader` | The row header cells, the row numbers |
| `rowHeaderCorner` | The corner above the row headers |
| `rowHeaderHighlighted` | A row number within the selected range, after `rowHeader` |
| `selectionFill` | The fill of the selected range, excluding the active cell |
| `selectionOutline` | The outline of the selected range |
| `fixedEdge` | The line between the fixed columns and the columns that scroll under them: at the trailing edge of those at the left, the leading edge of those at the right |
| `empty` | The box of the `empty` slot |

## Props

| Prop | Rust | Type | Default | Description |
|---|---|---|---|---|
| `columns` | `.columns(..)` | `DataTableColumn[]` | `[]` | The columns, left to right. Those fixed at the left lead, those fixed at the right close. |
| `data` | `.data(..)` | `Row[]` | `[]` | The rows: objects by column `key`, or arrays by position. |
| `rowCount` | `.row_count(..)` | `number` | the rows held | How many rows there are in all. |
| `dataStart` | `.data_start(..)` | `number` | `0` | The row of the first row of `data`. |
| `rowClasses` | `.row_classes(..)` | `string[]` | `[]` | Classes of the rows given, by their place in `data`: a row's own look, with no call into JS per row. |
| `cellClasses` | `.cell_classes(..)` | `DataTableCellClass[]` | `[]` | Classes of single cells, by data row and column index, after the part's and the column's `cellClass`. The cell's text stays the table's. |
| `rowHeight` | `.row_height(..)` | `number` | `32` | The height of a body row, in points; in a terminal a row is one Cell. |
| `headerHeight` | `.header_height(..)` | `number` | the row height | The height of a title row; in a terminal a title row is one Cell. |
| `groups` | `.groups(..)` | `DataTableColumnGroup[][]` | `[]` | Labels above the columns, lowest level first. |
| `sort` | `.sort(..)` | `DataTableSort` | | What the data is sorted by, shown on the title. |
| `rowSelectable` | `.row_selectable(..)` | `boolean` | `true` | Presses and keys select rows. |
| `columnSelectable` | `.column_selectable(..)` | `boolean` | `true` | A title's press selects its column, and the horizontal keys move between columns. |
| `cellSelectable` | `.cell_selectable(..)` | `boolean` | `false` | Presses and keys select cells. |
| `cellRangeSelectable` | `.cell_range_selectable(..)` | `boolean` | `false` | With `cellSelectable`, enables mouse range drags and Shift extension with a press or the keys. |
| `selectOnModifierPress` | `.select_on_modifier_press(..)` | `boolean` | `true` | A press with Shift or the command key held selects the row, cell or title. |
| `selection` | `.selection(..)` | `DataTableSelection` | | What is selected, when the app sets it. |
| `loopSelection` | `.loop_selection(..)` | `boolean` | `true` | The arrow keys go around the ends. |
| `accessibilityLabel` | `.accessibility_label(..)` | `string` | none | What screen readers call the table. |
| `rowHeader` | `.row_header(..)` | `boolean` | shown with `cellSelectable` | A column of row numbers at the left. |
| `stripe` | `.stripe(..)` | `boolean` | `false` | Odd rows get the `rowOdd` part. |
| `resizableColumns` | `.resizable_columns(..)` | `boolean` | `true` | A drag of a column's edge resizes it. |
| `movableColumns` | `.movable_columns(..)` | `boolean` | `true` | A drag of a title moves its column. |
| `loading` | `.loading(..)` | `boolean` | `false` | The table is loading: `onLoadMore` waits and `loadingView` shows. |
| `hasMore` | `.has_more(..)` | `boolean` | `false` | There are more rows to load. |
| `loadMoreThreshold` | `.load_more_threshold(..)` | `number` | `20` | How many rows from the last make `onLoadMore` fire. |
| `fontFamily` | `.font_family(..)` | `string` | inherited | The font of the cells. |
| `fontSize` | `.font_size(..)` | `number` | `14` | The font size of the cells, in points. |
| `scrollbar` | `.scrollbar(..)` | `boolean` | `true` | The scroll bars. |
| `verticalScrollbar`, `horizontalScrollbar` | `.vertical_scrollbar(..)`, `.horizontal_scrollbar(..)` | `boolean` | `scrollbar` | One axis's scroll bar (the horizontal one is the desktops' bar under the table). |
| `bounces` | `.bounces(..)` | `boolean` | `true` | Whether scrolling bounces at the ends, where the platform does so. |
| `renderCell` | `.render_cell(..)` | `(cell: DataTableCell) => JSX.Element` | | Draws the cells in view. |
| `renderHeaderCell` | `.render_header_cell(..)` | `(cell: DataTableHeaderCell) => JSX.Element` | | Draws the titles. |
| `empty` | `.empty(..)` | `JSX.Element` | | What shows when there are no rows. |
| `loadingView` | `.loading_view(..)` | `JSX.Element` | | What shows over the rows while `loading`. |
| `classes` | `.classes(..)` | `DataTableClasses` | `{}` | Tailwind classes by part. |
| `styles` | `.styles(..)` | `DataTableStyles` | `{}` | Inline styles by part, over the classes. |
| `class`, `style` | style methods | `string`, `StyleProp<ViewStyle>` | | The table's box. |

## Events

| Event | Rust | Description |
|---|---|---|
| `onSelectionChange` | `.on_selection_change(\|selection: &Option<DataTableSelection>\| ..)` | The user changed the selection: `{ selection }`, a `{ row?, column?, range? }` or `null`. |
| `onRowPress` | `.on_row_press(\|event: &DataTablePress\| ..)` | A row or cell was pressed: `{ row, column?, clicks, shift, control, alt, platform }`. |
| `onColumnPress` | `.on_column_press(\|event: &DataTableColumnPress\| ..)` | A title was pressed: `{ column, clicks, shift, control, alt, platform }`. |
| `onDoublePress` | `.on_double_press(\|target: &DataTableTarget\| ..)` | A row, cell or title was pressed twice: `{ target }`, a `{ row?, column? }`. |
| `onRowActivate` | `.on_row_activate(\|row: &u32\| ..)` | The focused row was activated (Enter / Return): `{ row }`, the number `onRowPress` reports. |
| `onContextMenu` | `.on_context_menu(\|event: &DataTableContextMenu\| ..)` | A context menu was asked for: `{ row?, column?, x, y }`, the point in the root view. |
| `onSortChange` | `.on_sort_change(\|sort: &Option<DataTableSort>\| ..)` | A sort button was pressed: `{ sort }`, the next sort `{ key, direction }` or `null`. |
| `onColumnResize` | `.on_column_resize(\|key: &SharedString, width: &Points\| ..)` | A column was resized (`{ key, width }`), at every step of a drag and once more when a fit sets it. |
| `onColumnMove` | `.on_column_move(\|event: &DataTableColumnMove\| ..)` | A column was moved: `{ key, from, to, order }`. `order` contains all column keys, hidden columns included. |
| `onScroll` | `.on_scroll(\|e: &DataTableEvent\| ..)` | Reports `{ offset, contentSize, size }` after layout and when any of these changes, even within a row. Content and viewport sizes are in points and exclude headers, row numbers and fixed columns. |
| `onVisibleRowsChange` | `.on_visible_rows_change(\|range: &DataTableRange\| ..)` | The rows in view changed: `{ range }`, a `{ start, end }`. Fetch rows from here. |
| `onVisibleColumnsChange` | `.on_visible_columns_change(\|range: &DataTableRange\| ..)` | The scrolling columns in view changed: `{ range }`. |
| `onLoadMore` | `.on_load_more(\|\| ..)` | The rows in view came within `loadMoreThreshold` of the last while `hasMore` and not `loading`. |

## Related

- [Editor](./editor.md) and [DiffView](./diff-view.md): the other data-heavy base components.
- [Menu](./menu.md): the menu to open from `onContextMenu`.
- [`nsh/base`](../modules/nsh-base.md): the other base components.

### Fixed columns in Rust

`nsh_base::data_table::ColumnFixed` follows GPUI Kit's column-side naming. `None` (the default) scrolls normally;
`Left` and `Right` pin the column to that side. TS uses `false`, `"left"` and `"right"`,
with `true` retained as a shorthand for `"left"`.

```rust
use nsh_base::{DataTableColumn, data_table::ColumnFixed};

let mut actions = DataTableColumn::default();
actions.fixed = ColumnFixed::Right;
```
