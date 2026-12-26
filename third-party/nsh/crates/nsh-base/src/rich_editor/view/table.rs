//! Tables in the view: a table node is a grid whose items are its cells
//! (rows have no view: the walk of the tree flattens them), each placed at
//! its slots of the table's map, the columns as wide as their `colwidth`
//! (else sized by their content, at least `cellMinWidth`; with `fullWidth`
//! the table is at least as wide as the editor's text and those columns share
//! what the sized ones leave, or the last column takes it when every column
//! has a width), the rows at least
//! their `height`. Over the content box: the handles resizing columns and
//! rows on their right and bottom borders, the current cell's column and
//! row grips (on the table's top and left borders), which select and drag
//! a column or row (a press let go before it drags is reported to the
//! app), and the line showing where it drops. The
//! gestures are the content box's own presses and drags, so they take
//! nothing from its selecting: a press on a handle or a grip starts one.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use nsh_core::prelude::*;
use rustc_hash::FxHashMap;
use serde_json::Value;

use super::{
    RichEditorEvent, RichEditorTableMenu,
    controller::{BlockItem, Rv, Tree},
    geometry::{DOC, Geometry, Hit},
    parts::Part,
    render::part,
};
use crate::{
    rich_editor::{
        commands::BoxCommand,
        model::{Node, ResolvedPos},
        state::{EditorState, Selection, TextSelection},
        tables::{
            Axis, CellSelection, Rect, TableMap, TableRole, cell_around, column_widths,
            column_widths_in,
            commands::{move_table_column, move_table_row, set_column_width, set_row_height},
            find_table, is_cell, next_cell_in, selection_cell, table_role,
        },
    },
    theme,
};

/// Half the width of the band a column's (row's) border is resized from.
const HANDLE: f32 = 3.0;

/// A grip's band: its length along the border and its depth across it.
const GRIP: (f32, f32) = (24.0, 12.0);

/// How far a grip drags before it moves its row or column.
const DRAG_SLOP: f32 = 4.0;

/// The least height a row resizes to.
const MIN_ROW_HEIGHT: f32 = 16.0;

/// A table as laid out: in the content box.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TableLayout {
    /// The position before the table.
    pub(crate) pos: usize,
    /// Its box.
    pub(crate) bounds: Bounds<Points>,
    /// The horizontal scroll viewport's left and right in the content box.
    viewport_x: Option<(Points, Points)>,
    /// Each column's left and right.
    pub(crate) cols: Vec<(Points, Points)>,
    /// Each row's top and bottom.
    pub(crate) rows: Vec<(Points, Points)>,
    /// The least width of a column (`cellMinWidth`).
    pub(crate) min_width: Points,
    /// Whether columns and rows resize (`resizable`).
    pub(crate) resizable: bool,
    /// Whether the last column resizes too (`lastColumnResizable`).
    pub(crate) last_column_resizable: bool,
}

/// A gesture on a table, from a press on a handle or a grip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum TableDrag {
    /// Resizing column `col`, `start` wide at the press at x `from`.
    ColWidth {
        table: usize,
        col: usize,
        start: Points,
        from: Points,
        min: Points,
    },
    /// Resizing row `row`, `start` high at the press at y `from`.
    RowHeight {
        table: usize,
        row: usize,
        start: Points,
        from: Points,
    },
    /// Moving column `from` (pressed at `press`), over column `to`.
    MoveCol {
        table: usize,
        from: usize,
        press: Point<Points>,
        to: Option<usize>,
    },
    /// Moving row `from`, over row `to`.
    MoveRow {
        table: usize,
        from: usize,
        press: Point<Points>,
        to: Option<usize>,
    },
}

/// A table gesture with what turns the pointer's place in the root into
/// the content box's.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TableGesture {
    pub(crate) drag: TableDrag,
    /// The press in the content less the press in the root.
    pub(crate) shift: Point<Points>,
    /// The scroll offset at the press.
    pub(crate) scroll: Points,
    /// A grip's press that has not dragged past `DRAG_SLOP` and was not
    /// taken away: its release reports `onTableMenu`.
    pub(crate) grip_press: bool,
}

/// What a table gesture shows while it lasts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum TablePreview {
    /// Column `col` of the table at `table` is `width` wide.
    ColWidth {
        table: usize,
        col: usize,
        width: Points,
    },
    /// Row `row` is `height` high.
    RowHeight {
        table: usize,
        row: usize,
        height: Points,
    },
    /// A dragged row or column drops at this line.
    Drop(Bounds<Points>),
}

/// The table's options from its spec's `extra`: `cellMinWidth`,
/// `resizable`, `lastColumnResizable`.
fn options(table: &Node) -> (Points, bool, bool) {
    let extra = &table.ty().spec().extra;
    let min = extra
        .get("cellMinWidth")
        .and_then(Value::as_f64)
        .unwrap_or(25.0) as f32;
    let flag = |key: &str| extra.get(key).and_then(Value::as_bool).unwrap_or(true);
    (px(min), flag("resizable"), flag("lastColumnResizable"))
}

/// A length for a grid track (`120px`).
fn track_px(value: Points) -> String {
    format!("{}px", (value.0 * 10.0).round() / 10.0)
}

/// Whether the table fills the width it is given (`fullWidth`).
fn full_width(table: &Node) -> bool {
    table
        .ty()
        .spec()
        .extra
        .get("fullWidth")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Whether column `col` of `table`, `drawn` wide, takes the room the
/// others leave in a `fullWidth` table: the last column, every other one
/// sized, and either without a width or drawn wider than its width. A drag
/// narrowing it shows nothing. As wide as its width (the table overflows),
/// it does not, and narrowing it narrows the table.
fn stretched_with(table: &Node, widths: &[Option<Points>], col: usize, drawn: Points) -> bool {
    let (min, _, _) = options(table);
    full_width(table)
        && col + 1 == widths.len()
        && widths[..col].iter().all(Option::is_some)
        && widths[col].is_none_or(|w| drawn - w.max(min) > px(0.5))
}

#[cfg(test)]
fn stretched(table: &Node, col: usize, drawn: Points) -> bool {
    stretched_with(table, &column_widths(table), col, drawn)
}

fn column_tracks_with(
    table: &Node,
    col_widths: &[Option<Points>],
    preview: Option<(usize, Points)>,
) -> String {
    let (min, _, _) = options(table);
    let full = full_width(table);
    let all_sized = col_widths
        .iter()
        .enumerate()
        .all(|(i, width)| matches!(preview, Some((col, _)) if col == i) || width.is_some());
    let last = col_widths.len().saturating_sub(1);
    col_widths
        .iter()
        .enumerate()
        .map(|(i, width)| {
            let width = match preview {
                Some((col, w)) if col == i => Some(w),
                _ => *width,
            };
            match width {
                Some(w) if full && all_sized && i == last => {
                    format!("minmax({},auto)", track_px(w.max(min)))
                }
                Some(w) => track_px(w.max(min)),
                None if full => "minmax(min-content,auto)".to_owned(),
                None => "fit-content(20rem)".to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Saved or dragged widths take precedence. Other columns fit their content
/// up to a readable line length, or, in a `fullWidth` table, share the room
/// left: the grid is as wide as the scroll view and an `auto` maximum
/// stretches into its free space (`fit-content` does not), while the
/// `min-content` minimum keeps a column that cannot wrap whole, overflowing
/// the grid so the table scrolls. A `fullWidth` table whose every column
/// has a width gives the room left to its last column, its width the
/// least it takes: the table never gets narrower than the editor's text.
pub(crate) fn column_tracks(table: &Node, preview: Option<(usize, Points)>) -> String {
    column_tracks_with(table, &column_widths(table), preview)
}

/// The grid's rows: at least each row's `height` (the preview's for the
/// row being resized), else as high as their content.
pub(crate) fn row_tracks(table: &Node, preview: Option<(usize, Points)>) -> String {
    (0..table.child_count())
        .map(|i| {
            let height = match preview {
                Some((row, h)) if row == i => Some(h),
                _ => table
                    .child(i)
                    .attrs()
                    .get("height")
                    .and_then(Value::as_f64)
                    .filter(|h| *h > 0.0)
                    .map(|h| px(h as f32)),
            };
            match height {
                Some(h) => format!("minmax({},auto)", track_px(h)),
                None => "auto".to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Where a cell sits in its table's grid: its first column and row lines
/// and the lines it ends at (1-based, as CSS counts them).
pub(crate) type GridLines = (i16, i16, i16, i16);

/// The placement of a cell the map does not place.
const UNPLACED: GridLines = (1, 2, 1, 2);

#[cfg(test)]
thread_local! {
    /// How many times this thread placed a table's cells: what the tests
    /// count to see an edit outside a table leave it alone.
    static PLACED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Where each cell of a table sits in its grid, by its block's id. Equal
/// after an edit that leaves the table's shape alone (text typed in a
/// cell), so that edit places none of its cells again.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct CellPlacements(FxHashMap<u64, GridLines>);

fn place_cells(
    map: &TableMap,
    table: &Node,
    cells: &[BlockItem],
) -> (FxHashMap<u64, Rect>, CellPlacements) {
    #[cfg(test)]
    PLACED.with(|n| n.set(n.get() + 1));
    let map_cells = map.cells_slice();
    let mut rect_idx = 0usize;
    let line = |n: usize| i16::try_from(n + 1).unwrap_or(i16::MAX);
    let mut placed = FxHashMap::with_capacity_and_hasher(cells.len(), Default::default());
    let mut rects = FxHashMap::with_capacity_and_hasher(cells.len(), Default::default());
    let mut blocks = cells.iter();
    // Offsets in the table's content, as the map's: its first row at 0.
    let mut row_pos = 0;
    for row in table.content().iter() {
        let mut cell_pos = row_pos + 1;
        for cell in row.content().iter() {
            let Some(block) = blocks.next() else {
                break;
            };
            while rect_idx < map_cells.len() && map_cells[rect_idx].0 < cell_pos {
                rect_idx += 1;
            }
            // A tree synced to a newer document than the node the
            // table's block holds yet has other cells: the block is
            // given the new node next, which runs this again.
            if block.node.ptr_eq(cell)
                && let Some(&(p, rect)) = map_cells.get(rect_idx)
                && p == cell_pos
            {
                rects.insert(block.id, rect);
                placed.insert(
                    block.id,
                    (
                        line(rect.left),
                        line(rect.right),
                        line(rect.top),
                        line(rect.bottom),
                    ),
                );
            }
            cell_pos += cell.node_size();
        }
        row_pos += row.node_size();
    }
    (rects, CellPlacements(placed))
}

impl CellPlacements {
    /// The placements of `table`'s cells, whose blocks are `cells`: the
    /// tree's children of the table, its cells row after row (the tree is
    /// synced before the table's block is given its node).
    #[cfg(test)]
    pub(crate) fn of(table: &Node, cells: &[BlockItem]) -> CellPlacements {
        let map = TableMap::compute(table);
        place_cells(&map, table, cells).1
    }

    /// Where the cell of block `id` sits.
    pub(crate) fn get(&self, id: u64) -> Option<GridLines> {
        self.0.get(&id).copied()
    }
}

/// Cached per-table view data built in one pass per table node change:
/// its map (seeded from `EditorState::table_map`), column widths, per-cell
/// rects, and CSS grid placements.
pub(crate) struct TableData {
    pub(crate) node: Node,
    pub(crate) map: Arc<TableMap>,
    pub(crate) widths: Vec<Option<Points>>,
    pub(crate) rects: FxHashMap<u64, Rect>,
    pub(crate) placements: Rc<CellPlacements>,
}

impl TableData {
    pub(crate) fn build(st: &EditorState, node: &Node, cells: &[BlockItem]) -> Self {
        let map = st.table_map(node);
        let widths = column_widths_in(&map, node);
        let (rects, placements) = place_cells(&map, node, cells);
        Self {
            node: node.clone(),
            map,
            widths,
            rects,
            placements: Rc::new(placements),
        }
    }

    pub(crate) fn ensure(
        latest: &Rc<RefCell<Option<Rc<TableData>>>>,
        tree: &Tree,
        st: &EditorState,
        id: u64,
        node: &Node,
    ) -> Rc<TableData> {
        if let Some(d) = latest.borrow().as_ref()
            && d.node.ptr_eq(node)
        {
            return d.clone();
        }
        let cells = tree
            .children
            .get(&id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let data = Rc::new(Self::build(st, node, cells));
        *latest.borrow_mut() = Some(data.clone());
        data
    }
}

/// Memoized table state shared across cell placements, grid column tracks,
/// grips, and layout calculations.
#[derive(Clone)]
pub(crate) struct TableMemo {
    pub(crate) latest: Rc<RefCell<Option<Rc<TableData>>>>,
    pub(crate) placements: Memo<Rc<CellPlacements>>,
    pub(crate) widths: Memo<Vec<Option<Points>>>,
}

fn table_memo(
    item: ReadSignal<BlockItem>,
    tree: Rc<RefCell<Tree>>,
    st: Rc<RefCell<EditorState>>,
) -> TableMemo {
    let latest: Rc<RefCell<Option<Rc<TableData>>>> = Rc::default();
    let placements = {
        let tree = tree.clone();
        let st = st.clone();
        let latest = latest.clone();
        computed(move || {
            let it = item.get();
            TableData::ensure(&latest, &tree.borrow(), &st.borrow(), it.id, &it.node)
                .placements
                .clone()
        })
    };
    let widths = {
        let latest = latest.clone();
        computed(move || {
            let it = item.get();
            TableData::ensure(&latest, &tree.borrow(), &st.borrow(), it.id, &it.node)
                .widths
                .clone()
        })
    };
    TableMemo {
        latest,
        placements,
        widths,
    }
}

impl Rv {
    /// Memoizes a drawn table's data under its block `id` for its cells,
    /// grid tracks and controls to share while the table's block scope
    /// lasts.
    pub(crate) fn track_table(&self, id: u64, item: ReadSignal<BlockItem>) {
        let memo = table_memo(item, self.tree.clone(), self.st.clone());
        let latest = memo.latest.clone();
        self.table_views.borrow_mut().insert(id, memo);
        let all = self.table_views.clone();
        cleanup(move || {
            let mut all = all.borrow_mut();
            // A block of the table made again since keeps its own.
            if all
                .get(&id)
                .is_some_and(|cur| Rc::ptr_eq(&cur.latest, &latest))
            {
                all.remove(&id);
            }
        });
    }

    /// Cached [`TableData`] for mounted table `id` (`node`), building it
    /// once (seeded from `st.table_map(node)`) when stale or missing.
    pub(crate) fn table_data(
        &self,
        tree: &Tree,
        st: &EditorState,
        id: u64,
        node: &Node,
    ) -> Option<Rc<TableData>> {
        let latest = self
            .table_views
            .borrow()
            .get(&id)
            .map(|m| m.latest.clone())?;
        Some(TableData::ensure(&latest, tree, st, id, node))
    }
}

/// A table's block: a grid, its top and left borders the theme's (every
/// side in a terminal).
pub(crate) fn grid(wrapper: View, rv: &Rv, item: ReadSignal<BlockItem>) -> View {
    let (cols_rv, rows_rv) = (rv.clone(), rv.clone());
    let table_id = item.get_untracked().id;
    let widths = rv.table_views.borrow().get(&table_id).map(|m| m.widths);
    let preview = computed(move || {
        let it = item.get();
        match cols_rv.table_preview.get() {
            Some(TablePreview::ColWidth { table, col, width })
                if cols_rv.block_pos(it.id) == Some(table) =>
            {
                Some((col, width))
            }
            _ => None,
        }
    });
    wrapper
        .grid()
        .self_start()
        .style_when(move || full_width(&item.get().node), |s| s.w(relative(1.0)))
        .grid_template_columns(move || {
            let it = item.get();
            match widths {
                Some(w) => w.with(|widths| {
                    SharedString::from(column_tracks_with(&it.node, widths, preview.get()))
                }),
                None => SharedString::from(column_tracks(&it.node, preview.get())),
            }
        })
        .grid_template_rows(move || {
            let it = item.get();
            let preview = match rows_rv.table_preview.get() {
                Some(TablePreview::RowHeight { table, row, height })
                    if rows_rv.block_pos(it.id) == Some(table) =>
                {
                    Some((row, height))
                }
                _ => None,
            };
            SharedString::from(row_tracks(&it.node, preview))
        })
        .border_t(px(1.0))
        .border_l(px(1.0))
        // A terminal draws no cell's line (only a box's): the table's
        // own box is closed on every side.
        .when(crate::terminal::is_terminal(), |v| {
            v.border_r(px(1.0)).border_b(px(1.0))
        })
        .border_color(move || theme().border)
}

/// A cell's block: placed at its slots, its right and bottom borders the
/// theme's, header cells on the theme's `muted`, and over its content
/// while a cell selection holds it, the `selectedCell` part (the theme's
/// selection color).
pub(crate) fn cell(wrapper: View, rv: &Rv, item: ReadSignal<BlockItem>) -> View {
    let first = item.get_untracked();
    let header = table_role(first.node.ty()) == Some(TableRole::HeaderCell);
    let table_id = first.parent & !(1 << 62);
    let min_width = rv
        .block_pos(table_id)
        .and_then(|pos| rv.st.borrow().doc().node_at(pos))
        .map_or(px(0.0), |table| options(&table).0);
    // Its table's block, which this cell's block is inside, keeps them
    // (`Rv::track_table`): the cell reads its own, and only a change of
    // the table's shape moves it.
    let placements = rv.table_views.borrow().get(&table_id).map(|m| m.placements);
    let cell_id = first.id;
    let at = computed(move || {
        placements
            .and_then(|p| p.with(|p| p.get(cell_id)))
            .unwrap_or(UNPLACED)
    });
    let selected_cells = rv.selected_cells;
    let selected = move || selected_cells.with(|s| s.contains(&cell_id));
    let overlay_rv = rv.clone();
    let hover = rv.hovered_table_cell;
    wrapper
        .when(is_desktop(), |v| {
            v.on_mouse_enter(move |_: &MouseEvent| {
                if hover.get_untracked() != Some(cell_id) {
                    hover.set(Some(cell_id));
                }
            })
        })
        .relative()
        .min_w(move || {
            let (start, end, _, _) = at.get();
            min_width * f32::from(end - start)
        })
        .col_start(move || at.get().0)
        .col_end(move || at.get().1)
        .row_start(move || at.get().2)
        .row_end(move || at.get().3)
        .px(px(8.0))
        .py(px(4.0))
        .border_r(px(1.0))
        .border_b(px(1.0))
        .border_color(move || theme().border)
        .when(header, |v| v.bg(move || theme().muted))
        .child(when(selected, move || {
            part(
                view()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .size_full()
                    .pointer_events(PointerEvents::None)
                    .bg(move || theme().selection()),
                &overlay_rv,
                Part::SelectedCell,
            )
        }))
}

/// A table the controls are drawn for: its block and its node.
#[derive(Clone)]
struct TableItem {
    id: u64,
    node: Node,
}

impl PartialEq for TableItem {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.node.ptr_eq(&other.node)
    }
}

/// The handles and grips of the tables, over the content, the inner
/// tables' over the outer's. Each table's are a region of their own that
/// runs again when that table moves or changes: every block's layout comes
/// as an event of its own, and one region over all the tables would lay
/// every table out again for each block.
///
/// They are in a layer of their own, out of the document's flow. The rows an
/// `each` has not made yet are sized as the views in the flow beside them:
/// beside the document, each would be as high as all of it.
pub(crate) fn controls(rv: Rv) -> impl IntoElement {
    let props = rv.props;
    let list_rv = rv.clone();
    let tables = computed(move || {
        list_rv.doc_rev.get();
        if !props.editable.get() {
            return Vec::new();
        }
        list_rv
            .tree
            .borrow()
            .tables
            .iter()
            .map(|(id, node)| TableItem {
                id: *id,
                node: node.clone(),
            })
            .collect::<Vec<_>>()
    });
    // Only the tables losing or gaining grips need to update as the
    // pointer or selection moves between cells.
    let active_rv = rv.clone();
    let active = computed(move || {
        active_rv.sel_rev.get();
        active_rv.doc_rev.get();
        active_rv.hovered_table_cell.get();
        active_rv.active_grips()
    });
    view()
        .absolute()
        .inset(px(0.0))
        .pointer_events(PointerEvents::BoxNone)
        // Beside a view placed absolutely, the rows not made yet are made at
        // once. The tables may have no controls now (no resize handles, and
        // the caret elsewhere), which would leave them waiting for the
        // viewport at places that are not their tables'.
        .child(view().absolute())
        .child(each(
            tables,
            |t: &TableItem| t.id,
            move |item, _| table_controls(rv.clone(), item, active),
        ))
}

/// The line showing where a dragged row or column drops, over the tables'
/// controls.
pub(crate) fn drop_line(rv: Rv) -> impl IntoElement {
    dynamic(move || {
        if !rv.props.editable.get() {
            return None;
        }
        let Some(TablePreview::Drop(line)) = rv.table_preview.get() else {
            return None;
        };
        Some(part(
            view()
                .absolute()
                .left(Length::from(line.origin.x))
                .top(Length::from(line.origin.y))
                .w(Length::from(line.size.width))
                .h(Length::from(line.size.height))
                .pointer_events(PointerEvents::None)
                .bg(move || theme().primary),
            &rv,
            Part::TableDropIndicator,
        ))
    })
}

/// A table's resize handles (desktops) and its current cell's grips,
/// placed from its layout: they follow its frame, its cells'
/// and the boxes around it ([`Rv::watch_table`]), not every block's.
fn table_controls(
    rv: Rv,
    item: ReadSignal<TableItem>,
    active: Memo<Option<ActiveGrips>>,
) -> impl IntoElement {
    let id = item.get_untracked().id;
    let moved = rv.watch_table(id);
    let grips = computed(move || active.get().filter(|g| g.table == id));
    // Its own resize's preview: another table's resize does not wake it.
    let preview_rv = rv.clone();
    let preview = computed(move || {
        let preview = preview_rv.table_preview.get()?;
        let table = match preview {
            TablePreview::ColWidth { table, .. } | TablePreview::RowHeight { table, .. } => table,
            TablePreview::Drop(_) => return None,
        };
        preview_rv.doc_rev.get();
        (preview_rv.block_pos(id) == Some(table)).then_some(preview)
    });
    dynamic(move || {
        let it = item.get();
        let grips = grips.get();
        let (_, resizable, _) = options(&it.node);
        let handles = resizable && is_desktop();
        // Nothing to draw: its layout is not followed either.
        if !handles && grips.is_none() {
            return Vec::new();
        }
        moved.get();
        let preview = preview.get();
        let Some(layout) = rv.table_layout(id, &it.node) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if handles {
            out.extend(resize_handles(&rv, &layout, preview));
        }
        if let Some(grips) = grips {
            out.extend(grip_bars(&rv, &layout, grips.col, grips.row));
        }
        out
    })
}

/// A band at `b` with `cursor`, its line (`line`, in the band) showing
/// on hover and while `active`.
fn band(
    rv: &Rv,
    b: Bounds<Points>,
    line: Bounds<Points>,
    cursor: Cursor,
    active: bool,
) -> AnyElement {
    view()
        .absolute()
        .left(Length::from(b.origin.x))
        .top(Length::from(b.origin.y))
        .w(Length::from(b.size.width))
        .h(Length::from(b.size.height))
        .cursor(cursor)
        .group()
        .child(part(
            view()
                .absolute()
                .left(Length::from(line.origin.x))
                .top(Length::from(line.origin.y))
                .w(Length::from(line.size.width))
                .h(Length::from(line.size.height))
                .pointer_events(PointerEvents::None)
                .bg(move || theme().primary)
                .opacity(if active { 1.0 } else { 0.0 })
                .group_hover(|s| s.opacity(1.0)),
            rv,
            Part::TableResizeHandle,
        ))
        .into_element()
}

fn resize_handles(rv: &Rv, t: &TableLayout, preview: Option<TablePreview>) -> Vec<AnyElement> {
    let mut out = Vec::new();
    let b = t.bounds;
    for (c, (_, right)) in t.cols.iter().enumerate() {
        if c + 1 == t.cols.len() && !t.last_column_resizable {
            continue;
        }
        let active = matches!(preview, Some(TablePreview::ColWidth { table, col, .. })
            if table == t.pos && col == c);
        out.push(band(
            rv,
            Bounds::new(
                Point::new(*right - px(HANDLE), b.origin.y),
                Size::new(px(HANDLE * 2.0), b.size.height),
            ),
            Bounds::new(
                Point::new(px(HANDLE - 1.0), px(0.0)),
                Size::new(px(2.0), b.size.height),
            ),
            Cursor::ColResize,
            active,
        ));
    }
    for (r, (_, bottom)) in t.rows.iter().enumerate() {
        let active = matches!(preview, Some(TablePreview::RowHeight { table, row, .. })
            if table == t.pos && row == r);
        out.push(band(
            rv,
            Bounds::new(
                Point::new(b.origin.x, *bottom - px(HANDLE)),
                Size::new(b.size.width, px(HANDLE * 2.0)),
            ),
            Bounds::new(
                Point::new(px(0.0), px(HANDLE - 1.0)),
                Size::new(b.size.width, px(2.0)),
            ),
            Cursor::RowResize,
            active,
        ));
    }
    out
}

/// The grip bands of a column (on the table's top border, centered over
/// it) and of a row (on its left border).
fn col_grip(t: &TableLayout, col: usize) -> Option<Bounds<Points>> {
    let (left, right) = *t.cols.get(col)?;
    let center = (left + right) * 0.5;
    let mut start = center - px(GRIP.0 / 2.0);
    let mut end = start + px(GRIP.0);
    if let Some((left, right)) = t.viewport_x {
        start = start.max(left);
        end = end.min(right);
    }
    (start < end).then(|| {
        Bounds::new(
            Point::new(start, t.bounds.origin.y - px(GRIP.1 / 2.0)),
            Size::new(end - start, px(GRIP.1)),
        )
    })
}

fn row_grip(t: &TableLayout, row: usize) -> Bounds<Points> {
    let (top, bottom) = t.rows[row];
    let center = (top + bottom) * 0.5;
    Bounds::new(
        Point::new(
            t.viewport_x.map_or(t.bounds.origin.x, |(left, _)| left) - px(GRIP.1 / 2.0),
            center - px(GRIP.0 / 2.0),
        ),
        Size::new(px(GRIP.1), px(GRIP.0)),
    )
}

/// The grips: a small bar on each, in the theme's `muted-foreground` (the
/// `tableGrip` part).
fn grip_bars(rv: &Rv, t: &TableLayout, col: usize, row: usize) -> Vec<AnyElement> {
    let bar = |b: Bounds<Points>, horizontal: bool| {
        let (w, h) = if horizontal { (16.0, 4.0) } else { (4.0, 16.0) };
        view()
            .absolute()
            .left(Length::from(b.origin.x))
            .top(Length::from(b.origin.y))
            .w(Length::from(b.size.width))
            .h(Length::from(b.size.height))
            .items_center()
            .justify_center()
            .cursor(Cursor::Grab)
            .child(part(
                view()
                    .w(px(w).min(b.size.width))
                    .h(px(h))
                    .rounded(px(2.0))
                    .pointer_events(PointerEvents::None)
                    .bg(move || theme().muted_foreground.opacity(0.6)),
                rv,
                Part::TableGrip,
            ))
            .into_element()
    };
    let mut out: Vec<AnyElement> = col_grip(t, col).map(|b| bar(b, true)).into_iter().collect();
    out.push(bar(row_grip(t, row), false));
    out
}

fn contains(b: &Bounds<Points>, p: Point<Points>) -> bool {
    p.x >= b.origin.x
        && p.x < b.origin.x + b.size.width
        && p.y >= b.origin.y
        && p.y < b.origin.y + b.size.height
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ActiveGrips {
    table: u64,
    col: usize,
    row: usize,
}

impl Rv {
    /// The cells of column `col` (row `row`) of the table at `table`, as a
    /// column (row) selection.
    fn line_selection(
        &self,
        state: &EditorState,
        table: usize,
        axis: Axis,
        index: usize,
    ) -> Option<Selection> {
        let doc = state.doc();
        let node = doc.node_at(table)?;
        let map = {
            let tree = self.tree.borrow();
            tree.id_at(table)
                .and_then(|id| self.table_data(&tree, state, id, &node))
                .map(|d| d.map.clone())
                .unwrap_or_else(|| state.table_map(&node))
        };
        let start = table + 1;
        let (first, last) = match axis {
            Axis::Horizontal => (
                map.map.get(index)?,
                map.map.get((map.height - 1) * map.width + index)?,
            ),
            Axis::Vertical => (
                map.map.get(index * map.width)?,
                map.map.get(index * map.width + map.width - 1)?,
            ),
        };
        let (a, b) = (
            doc.resolve(start + first).ok()?,
            doc.resolve(start + last).ok()?,
        );
        match axis {
            Axis::Horizontal => CellSelection::col_selection_in(a, b, &node, start, map),
            Axis::Vertical => CellSelection::row_selection_in(a, b, &node, start, map),
        }
        .map(Into::into)
    }

    fn grips_for_cell(&self, state: &EditorState, cell: &ResolvedPos) -> Option<ActiveGrips> {
        let depth = cell.depth.checked_sub(1)?;
        let start = cell.start(depth);
        let table = cell.node(depth);
        let tree = self.tree.borrow();
        let id = tree.id_at(start.checked_sub(1)?)?;
        let rect = if let Some(data) = self.table_data(&tree, state, id, table)
            && let Some(cell_id) = tree.id_at(cell.pos)
            && let Some(&rect) = data.rects.get(&cell_id)
        {
            rect
        } else {
            state
                .table_map(table)
                .try_find_cell(cell.pos.checked_sub(start)?)?
        };
        Some(ActiveGrips {
            table: id,
            col: rect.left,
            row: rect.top,
        })
    }

    fn active_grips(&self) -> Option<ActiveGrips> {
        let state = self.st.borrow();
        if let Some(cell) = self
            .hovered_table_cell
            .get_untracked()
            .and_then(|id| self.block_pos(id))
            .and_then(|pos| state.doc().resolve(pos).ok())
            .and_then(|pos| self.grips_for_cell(&state, &pos))
        {
            return Some(cell);
        }
        find_table(state.selection().resolved_head())?;
        self.grips_for_cell(&state, &selection_cell(&state)?)
    }

    pub(crate) fn clear_table_hover_outside(&self, at: Point<Points>) {
        let Some(id) = self.hovered_table_cell.get_untracked() else {
            return;
        };
        let geo = self.geo.borrow();
        if let Some(origin) = geo.origin(id)
            && let Some((_, frame)) = geo.frames.get(&id)
            && contains(&Bounds::new(origin, frame.size), at)
        {
            return;
        }
        drop(geo);
        // The grips sit across the outside border of the cell's table.
        if let Some(ActiveGrips { table, col, row }) = self.active_grips()
            && let Some(node) = self
                .block_pos(table)
                .and_then(|p| self.st.borrow().doc().node_at(p))
            && let Some(t) = self.table_layout(table, &node)
            && (col_grip(&t, col).is_some_and(|b| contains(&b, at))
                || contains(&row_grip(&t, row), at))
        {
            return;
        }
        self.hovered_table_cell.set(None);
    }

    /// The place at `at` (content box): in the innermost cell it is in,
    /// that cell's (a neighbor's text beside it may be nearer), else the
    /// nearest anywhere.
    pub(crate) fn hit(&self, at: Point<Points>) -> Option<Hit> {
        let range = {
            let tree = self.tree.borrow();
            let geo = self.geo.borrow();
            tree.tables
                .iter()
                .filter_map(|(id, _)| tree.children.get(id))
                .flatten()
                .filter(|b| is_cell(&b.node))
                .filter(|b| {
                    let (Some(o), Some((_, f))) = (geo.origin(b.id), geo.frames.get(&b.id)) else {
                        return false;
                    };
                    contains(&Bounds::new(o, f.size), at)
                })
                .min_by_key(|b| b.node.node_size())
                .and_then(|b| {
                    let pos = tree.pos(b.id)?;
                    Some((pos, pos + b.node.node_size()))
                })
        };
        let geo = self.geo.borrow();
        range
            .and_then(|range| geo.hit_in(at, Some(range)))
            .or_else(|| geo.hit(at))
    }

    /// How far left and right the tables whose rows run across `y` (in
    /// the content box) reach as scrolled sideways: past the content box's
    /// edges when wider than it. None when no table's rows do.
    pub(crate) fn table_reach(&self, y: Points) -> Option<(Points, Points)> {
        let geo = self.geo.borrow();
        geo.table_scroll
            .keys()
            .filter_map(|id| {
                let origin = geo.origin(*id)?;
                let (_, grid) = geo.frames.get(id)?;
                (y >= origin.y && y < origin.y + grid.size.height)
                    .then(|| (origin.x, origin.x + grid.size.width))
            })
            .reduce(|(left, right), (l, r)| (left.min(l), right.max(r)))
    }

    /// The tables as laid out, from their cells' frames.
    pub(crate) fn table_layouts(&self) -> Vec<TableLayout> {
        let st = self.st.borrow();
        let tree = self.tree.borrow();
        let geo = self.geo.borrow();
        let mut out: Vec<TableLayout> = tree
            .tables
            .iter()
            .filter_map(|(id, node)| {
                let data = self.table_data(&tree, &st, *id, node);
                layout_of(&tree, &geo, &st, *id, node, data.as_deref())
            })
            .collect();
        crate::sort::sort_by_key(&mut out, |t| t.pos);
        out
    }

    /// Table `id` (`node`) as laid out.
    fn table_layout(&self, id: u64, node: &Node) -> Option<TableLayout> {
        let st = self.st.borrow();
        let tree = self.tree.borrow();
        let geo = self.geo.borrow();
        let data = self.table_data(&tree, &st, id, node);
        layout_of(&tree, &geo, &st, id, node, data.as_deref())
    }

    /// Table `id`'s revision of its layout, which [`Self::table_moved`]
    /// moves, for as long as the scope it is watched in lasts.
    pub(crate) fn watch_table(&self, id: u64) -> ReadSignal<u64> {
        let rev = signal(0_u64);
        self.table_revs.borrow_mut().insert(id, rev);
        let revs = self.table_revs.clone();
        cleanup(move || {
            let mut revs = revs.borrow_mut();
            // A scope watching it again since keeps its own.
            if revs.get(&id) == Some(&rev) {
                revs.remove(&id);
            }
        });
        rev.read_only()
    }

    /// Box `id`, in box `parent`, moved or resized, or where its children
    /// start did: the layouts of the tables it is part of change. They are
    /// the table it is, the table whose cell it is, and the tables in it.
    pub(crate) fn table_moved(&self, id: u64, parent: Option<u64>) {
        let moved: Vec<Signal<u64>> = {
            let revs = self.table_revs.borrow();
            if revs.is_empty() {
                return;
            }
            let tree = self.tree.borrow();
            let inner = tree.table_holders.get(&id).into_iter().flatten().copied();
            let document = (id == DOC)
                .then_some(tree.tables.as_slice())
                .into_iter()
                .flatten()
                .map(|(table, _)| *table);
            [id].into_iter()
                .chain(parent)
                .chain(inner)
                .chain(document)
                .filter_map(|table| revs.get(&table).copied())
                .collect()
        };
        for rev in moved {
            rev.update(|r| *r += 1);
        }
    }

    /// The table gesture a press at `at` (content box) starts: on a grip
    /// of the current cell, else on a column's or row's border.
    pub(crate) fn table_target(&self, at: Point<Points>) -> Option<TableDrag> {
        let layouts = self.table_layouts();
        let active = self.active_grips();
        // Inner tables first: their grips and borders lie over the outer's.
        for t in layouts.iter().rev() {
            if let Some(grips) = active.filter(|g| self.block_pos(g.table) == Some(t.pos)) {
                if col_grip(t, grips.col).is_some_and(|b| contains(&b, at)) {
                    return Some(TableDrag::MoveCol {
                        table: t.pos,
                        from: grips.col,
                        press: at,
                        to: None,
                    });
                }
                if contains(&row_grip(t, grips.row), at) {
                    return Some(TableDrag::MoveRow {
                        table: t.pos,
                        from: grips.row,
                        press: at,
                        to: None,
                    });
                }
            }
            if !t.resizable || !is_desktop() {
                continue;
            }
            // The bands `resize_handles` draws: across the table, centered on
            // each border, so the last column's and row's reach past its edge.
            let b = t.bounds;
            let near = |edge: Points, v: Points| (edge - v).0.abs() <= HANDLE;
            let in_height = at.y >= b.top() && at.y < b.bottom();
            let in_width = at.x >= b.left() && at.x < b.right();
            for (c, (left, right)) in t.cols.iter().enumerate() {
                if c + 1 == t.cols.len() && !t.last_column_resizable {
                    continue;
                }
                if in_height && near(*right, at.x) {
                    return Some(TableDrag::ColWidth {
                        table: t.pos,
                        col: c,
                        start: *right - *left,
                        from: at.x,
                        min: t.min_width,
                    });
                }
            }
            for (r, (top, bottom)) in t.rows.iter().enumerate() {
                if in_width && near(*bottom, at.y) {
                    return Some(TableDrag::RowHeight {
                        table: t.pos,
                        row: r,
                        start: *bottom - *top,
                        from: at.y,
                    });
                }
            }
        }
        None
    }

    /// A press starting table gesture `drag`: a grip selects its column or
    /// row at once; the rest happens as it drags, and on desktops a grip let
    /// go before it dragged reports its press. On touch screens a press is a
    /// tap and reports at once.
    pub(crate) fn start_table_drag(&self, drag: TableDrag, at: Point<Points>, page: Point<Points>) {
        let state = self.session.state();
        let selection = match drag {
            TableDrag::MoveCol { table, from, .. } => {
                self.line_selection(&state, table, Axis::Horizontal, from)
            }
            TableDrag::MoveRow { table, from, .. } => {
                self.line_selection(&state, table, Axis::Vertical, from)
            }
            _ => None,
        };
        if let Some(selection) = selection {
            self.set_pointer_selection(selection, false);
        }
        let shift = Point::new(at.x - page.x, at.y - page.y);
        if is_desktop() {
            *self.table_gesture.borrow_mut() = Some(TableGesture {
                drag,
                shift,
                scroll: self.scroll_y.get_untracked(),
                grip_press: matches!(drag, TableDrag::MoveCol { .. } | TableDrag::MoveRow { .. }),
            });
        } else {
            self.report_table_menu(drag, shift, px(0.0));
        }
    }

    /// The platform took the pointer from a table gesture: its release is
    /// no press of a grip.
    pub(crate) fn cancel_table_press(&self) {
        if let Some(gesture) = self.table_gesture.borrow_mut().as_mut() {
            gesture.grip_press = false;
        }
    }

    /// Reports `onTableMenu` for the grip `drag` pressed: `shift` is
    /// the press in the content less the press in the root, `scrolled` the
    /// scroll since the press.
    fn report_table_menu(&self, drag: TableDrag, shift: Point<Points>, scrolled: Points) {
        let (table, row, column) = match drag {
            TableDrag::MoveCol { table, from, .. } => (table, None, Some(from)),
            TableDrag::MoveRow { table, from, .. } => (table, Some(from), None),
            _ => return,
        };
        // A grip the document lost while it was held (its table or line
        // gone) has no place for a menu: no press.
        let Some(grip) = self
            .table_layouts()
            .into_iter()
            .find(|t| t.pos == table)
            .and_then(|t| match (row, column) {
                (_, Some(col)) => col_grip(&t, col),
                (Some(row), None) => (row < t.rows.len()).then(|| row_grip(&t, row)),
                (None, None) => None,
            })
        else {
            return;
        };
        let bounds = Bounds::new(
            Point::new(grip.origin.x - shift.x, grip.origin.y - shift.y - scrolled),
            grip.size,
        );
        self.cx
            .emit(RichEditorEvent::TableMenu(RichEditorTableMenu {
                table: table as u32,
                row: row.map(|r| r as u32),
                column: column.map(|c| c as u32),
                bounds,
            }));
    }

    /// Whether a table gesture is under way.
    pub(crate) fn table_dragging(&self) -> bool {
        self.table_gesture.borrow().is_some()
    }

    /// The pointer of a table gesture moved to `page` (root).
    pub(crate) fn table_drag_to(&self, page: Point<Points>) {
        let Some(mut gesture) = *self.table_gesture.borrow() else {
            return;
        };
        let scrolled = self.scroll_y.get_untracked() - gesture.scroll;
        let at = Point::new(
            page.x + gesture.shift.x,
            page.y + gesture.shift.y + scrolled,
        );
        // Past the slop in any direction, a grip's press is a drag.
        if gesture.grip_press
            && let TableDrag::MoveCol { press, .. } | TableDrag::MoveRow { press, .. } =
                gesture.drag
            && (at.x - press.x).0.hypot((at.y - press.y).0) >= DRAG_SLOP
        {
            // Both: the stored gesture too, since the moves below may return
            // before `gesture` is written back.
            gesture.grip_press = false;
            self.cancel_table_press();
        }
        let preview = match &mut gesture.drag {
            TableDrag::ColWidth {
                table,
                col,
                start,
                from,
                min,
            } => Some(TablePreview::ColWidth {
                table: *table,
                col: *col,
                width: (*start + at.x - *from).max(*min),
            }),
            TableDrag::RowHeight {
                table,
                row,
                start,
                from,
            } => Some(TablePreview::RowHeight {
                table: *table,
                row: *row,
                height: (*start + at.y - *from).max(px(MIN_ROW_HEIGHT)),
            }),
            TableDrag::MoveCol {
                table,
                from,
                press,
                to,
            } => {
                if to.is_none() && (at.x - press.x).0.abs() < DRAG_SLOP {
                    return;
                }
                let layout = self.table_layouts().into_iter().find(|t| t.pos == *table);
                layout.and_then(|t| {
                    let target = index_at(&t.cols, at.x)?;
                    *to = Some(target);
                    let x = if target < *from {
                        t.cols[target].0
                    } else {
                        t.cols[target].1
                    };
                    Some(TablePreview::Drop(Bounds::new(
                        Point::new(x - px(1.0), t.bounds.origin.y),
                        Size::new(px(2.0), t.bounds.size.height),
                    )))
                })
            }
            TableDrag::MoveRow {
                table,
                from,
                press,
                to,
            } => {
                if to.is_none() && (at.y - press.y).0.abs() < DRAG_SLOP {
                    return;
                }
                let layout = self.table_layouts().into_iter().find(|t| t.pos == *table);
                layout.and_then(|t| {
                    let target = index_at(&t.rows, at.y)?;
                    *to = Some(target);
                    let y = if target < *from {
                        t.rows[target].0
                    } else {
                        t.rows[target].1
                    };
                    Some(TablePreview::Drop(Bounds::new(
                        Point::new(t.bounds.origin.x, y - px(1.0)),
                        Size::new(t.bounds.size.width, px(2.0)),
                    )))
                })
            }
        };
        *self.table_gesture.borrow_mut() = Some(gesture);
        if self.table_preview.get_untracked() != preview {
            self.table_preview.set(preview);
        }
    }

    /// Whether column `col` of the table at `table`, `drawn` wide, is
    /// stretched into a `fullWidth` table's room ([`stretched`]).
    fn stretched(&self, table: usize, col: usize, drawn: Points) -> bool {
        let state = self.session.state();
        let Some(node) = state.doc().node_at(table) else {
            return false;
        };
        let tree = self.tree.borrow();
        if let Some(id) = tree.id_at(table)
            && let Some(data) = self.table_data(&tree, &state, id, &node)
        {
            return stretched_with(&node, &data.widths, col, drawn);
        }
        stretched_with(
            &node,
            &column_widths_in(&state.table_map(&node), &node),
            col,
            drawn,
        )
    }

    /// A table gesture ended: the width, height or move it previewed, as
    /// one change.
    pub(crate) fn table_release(&self) {
        let gesture = self.table_gesture.borrow_mut().take();
        let preview = self.table_preview.get_untracked();
        if preview.is_some() {
            self.table_preview.set(None);
        }
        let Some(gesture) = gesture else {
            return;
        };
        if !self.editable() {
            return;
        }
        if gesture.grip_press {
            let scrolled = self.scroll_y.get_untracked() - gesture.scroll;
            self.report_table_menu(gesture.drag, gesture.shift, scrolled);
            return;
        }
        let command: Option<BoxCommand> = match (gesture.drag, preview) {
            (
                TableDrag::ColWidth {
                    table, col, start, ..
                },
                Some(TablePreview::ColWidth { width, .. }),
            ) if width != start && !(width < start && self.stretched(table, col, start)) => {
                Some(set_column_width(Some(table), col, Some(width)))
            }
            (
                TableDrag::RowHeight {
                    table, row, start, ..
                },
                Some(TablePreview::RowHeight { height, .. }),
            ) if height != start => Some(set_row_height(Some(table), row, Some(height))),
            (
                TableDrag::MoveCol {
                    table,
                    from,
                    to: Some(to),
                    ..
                },
                _,
            ) if to != from => Some(move_table_column(Some(table), from, to, true)),
            (
                TableDrag::MoveRow {
                    table,
                    from,
                    to: Some(to),
                    ..
                },
                _,
            ) if to != from => Some(move_table_row(Some(table), from, to, true)),
            _ => None,
        };
        if let Some(command) = command {
            self.run_command(&command);
        }
    }

    /// Runs `command` on the session's state, dispatching what it does.
    pub(crate) fn run_command(&self, command: &BoxCommand) -> bool {
        let state = self.session.state();
        let mut trs = Vec::new();
        let applied = command(&state, Some(&mut |tr| trs.push(tr)));
        for tr in trs {
            self.dispatch(tr);
        }
        applied
    }

    /// The box around a cell selection's cells (none for other
    /// selections).
    pub(crate) fn cells_box(&self) -> Option<Bounds<Points>> {
        let state = self.st.borrow();
        let cells = state.selection().as_custom::<CellSelection>()?;
        let tree = self.tree.borrow();
        let geo = self.geo.borrow();
        cells
            .positions()
            .iter()
            .filter_map(|pos| {
                let id = tree.id_at(*pos)?;
                let origin = geo.origin(id)?;
                let (_, frame) = geo.frames.get(&id)?;
                Some(Bounds::new(origin, frame.size))
            })
            .reduce(|a, b| a.union(&b))
    }

    /// Up or Down (`dir`) from the first or last line of a cell's first or
    /// last textblock: into the cell above or below, at the x the caret
    /// keeps (none when there is no such cell, or the caret is not there).
    pub(crate) fn table_vertical(
        &self,
        head: &ResolvedPos,
        x: Points,
        dir: i32,
    ) -> Option<Selection> {
        let cell = cell_around(head)?;
        // The head's textblock is the cell's first (last) block, all the
        // way down.
        for d in (cell.depth + 1)..head.depth {
            let index = head.index(d);
            let edge = if dir < 0 {
                0
            } else {
                head.node(d).child_count().checked_sub(1)?
            };
            if index != edge {
                return None;
            }
        }
        let depth = cell.depth.checked_sub(1)?;
        let table_pos = cell.start(depth).checked_sub(1)?;
        let table = cell.node(depth);
        let next = {
            let state = self.st.borrow();
            let tree = self.tree.borrow();
            let map = tree
                .id_at(table_pos)
                .and_then(|id| self.table_data(&tree, &state, id, table))
                .map(|d| d.map.clone())
                .unwrap_or_else(|| state.table_map(table));
            next_cell_in(&map, &cell, Axis::Vertical, dir)?
        };
        let frame = {
            let tree = self.tree.borrow();
            let geo = self.geo.borrow();
            tree.id_at(next.pos)
                .and_then(|id| Some(Bounds::new(geo.origin(id)?, geo.frames.get(&id)?.1.size)))
        };
        let doc = head.doc();
        if let Some(frame) = frame {
            let y = if dir > 0 {
                frame.origin.y + px(1.0)
            } else {
                frame.origin.y + frame.size.height - px(1.0)
            };
            let x = x
                .max(frame.origin.x)
                .min(frame.origin.x + frame.size.width - px(1.0));
            let range = next
                .node_after()
                .map(|cell| (next.pos, next.pos + cell.node_size()));
            if let Some(Hit::Text(pos, side)) = self.geo.borrow().hit_in(Point::new(x, y), range)
                && let Ok(at) = doc.resolve(pos)
            {
                return Some(TextSelection::with_affinity(at.clone(), at, side).into());
            }
        }
        if dir > 0 {
            Some(Selection::near(&next, 1))
        } else {
            let node = next.node_after()?;
            let end = doc.resolve(next.pos + node.node_size() - 1).ok()?;
            Some(Selection::near(&end, -1))
        }
    }
}

/// The index of the line (column or row) spanning `v`, the nearest end's
/// past them.
fn index_at(lines: &[(Points, Points)], v: Points) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    if let Some(i) = lines.iter().position(|(a, b)| v >= *a && v < *b) {
        return Some(i);
    }
    Some(if v < lines[0].0 { 0 } else { lines.len() - 1 })
}

/// Table `table_id` (`table_node`) as laid out, from its cells' frames.
fn layout_of(
    tree: &Tree,
    geo: &Geometry,
    st: &EditorState,
    table_id: u64,
    table_node: &Node,
    data: Option<&TableData>,
) -> Option<TableLayout> {
    let table_pos = tree.pos(table_id)?;
    let (Some(origin), Some((_, frame))) = (geo.origin(table_id), geo.frames.get(&table_id)) else {
        return None;
    };
    let bounds = Bounds::new(origin, frame.size);
    let fallback_map;
    let map = match data {
        Some(d) => &*d.map,
        None => {
            fallback_map = st.table_map(table_node);
            &*fallback_map
        }
    };
    let start = table_pos + 1;
    let mut lefts = vec![None; map.width];
    let mut rights = vec![None; map.width];
    let mut tops = vec![None; map.height];
    let mut bottoms = vec![None; map.height];
    for cell in tree.children.get(&table_id).into_iter().flatten() {
        let rect = match data {
            Some(d) => d.rects.get(&cell.id).copied(),
            None => tree
                .pos(cell.id)
                .and_then(|p| p.checked_sub(start))
                .and_then(|p| map.try_find_cell(p)),
        };
        let Some(rect) = rect else {
            continue;
        };
        let (Some(o), Some((_, f))) = (geo.origin(cell.id), geo.frames.get(&cell.id)) else {
            continue;
        };
        lefts[rect.left] = Some(o.x);
        rights[rect.right - 1] = Some(o.x + f.size.width);
        tops[rect.top] = Some(o.y);
        bottoms[rect.bottom - 1] = Some(o.y + f.size.height);
    }
    // Columns past a `fullWidth` grid's box (wider than the editor) are
    // still the table's: its bounds reach the last cell's right edge.
    let right = rights
        .iter()
        .flatten()
        .fold(bounds.origin.x + bounds.size.width, |a, &r| a.max(r));
    let bounds = Bounds::new(
        bounds.origin,
        Size::new(right - bounds.origin.x, bounds.size.height),
    );
    let cols = edges(
        &lefts,
        &rights,
        bounds.origin.x,
        bounds.origin.x + bounds.size.width,
    );
    let rows = edges(
        &tops,
        &bottoms,
        bounds.origin.y,
        bounds.origin.y + bounds.size.height,
    );
    let (min_width, resizable, last_column_resizable) = options(table_node);
    Some(TableLayout {
        pos: table_pos,
        bounds,
        viewport_x: geo.table_scroll.get(&table_id).map(|(offset, width)| {
            let left = origin.x + *offset;
            (left, left + *width)
        }),
        cols,
        rows,
        min_width,
        resizable,
        last_column_resizable,
    })
}

/// Each line's start and end from the cells starting and ending at it,
/// the neighbors' where no cell does, the table's edges at its ends.
fn edges(
    starts: &[Option<Points>],
    ends: &[Option<Points>],
    first: Points,
    last: Points,
) -> Vec<(Points, Points)> {
    let n = starts.len();
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let start = starts[i]
            .or_else(|| i.checked_sub(1).and_then(|j| ends[j]))
            .unwrap_or(if i == 0 { first } else { px(f32::NAN) });
        let end = ends[i]
            .or_else(|| starts.get(i + 1).copied().flatten())
            .unwrap_or(if i + 1 == n { last } else { px(f32::NAN) });
        out.push((start, end));
    }
    // What is still unknown shares the room between what is.
    for i in 0..n {
        if out[i].0.0.is_nan() {
            out[i].0 = if i > 0 && !out[i - 1].1.0.is_nan() {
                out[i - 1].1
            } else {
                first + (last - first) * (i as f32 / n as f32)
            };
        }
        if out[i].1.0.is_nan() {
            out[i].1 = first + (last - first) * ((i + 1) as f32 / n as f32);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_editor::{
        extensions::{ExtensionManager, kit},
        model::{Attrs, Fragment},
        tables::test_util::{at, doc, first_table, grid, in_cell, p, schema, table, td, tds, tr},
    };

    /// The blocks of `table`'s cells, row after row, as the tree gives
    /// them: in box `table_id`, with ids from `first` on.
    fn cell_blocks(table: &Node, table_id: u64, first: u64) -> Vec<BlockItem> {
        table
            .content()
            .iter()
            .flat_map(|row| row.content().iter().cloned().collect::<Vec<_>>())
            .zip(first..)
            .map(|(node, id)| BlockItem {
                id,
                node,
                parent: table_id,
            })
            .collect()
    }

    /// `doc` with `x` typed at `pos`.
    fn typed_at(doc: &Node, pos: usize) -> Node {
        let state = at(doc.clone(), pos);
        let mut tr = state.tr();
        tr.insert_text("x", Some(pos), None);
        state.apply(tr).unwrap().doc().clone()
    }

    #[test]
    fn tracks_follow_widths_and_heights() {
        let s = schema();
        let mut attrs = Attrs::new();
        attrs.insert("colwidth".into(), serde_json::json!([120]));
        let wide = s
            .node(
                "tableCell",
                Some(attrs),
                Fragment::from(vec![p("a")]),
                vec![],
            )
            .unwrap();
        let mut row_attrs = Attrs::new();
        row_attrs.insert("height".into(), serde_json::json!(40));
        let row = s
            .node(
                "tableRow",
                Some(row_attrs),
                Fragment::from(vec![wide, td("b")]),
                vec![],
            )
            .unwrap();
        let t = table(vec![row, tr(vec![td("c"), td("d")])]);
        assert_eq!(column_tracks(&t, None), "120px fit-content(20rem)");
        assert_eq!(column_tracks(&t, Some((1, px(10.0)))), "120px 25px");
        assert_eq!(row_tracks(&t, None), "minmax(40px,auto) auto");
        assert_eq!(
            row_tracks(&t, Some((1, px(30.0)))),
            "minmax(40px,auto) minmax(30px,auto)"
        );
    }

    #[test]
    fn a_full_width_tables_last_sized_column_takes_the_room_left() {
        let manager = ExtensionManager::with_core(vec![
            kit::starter_kit(),
            kit::table_kit().configure(serde_json::json!({ "table": { "fullWidth": true } })),
        ])
        .unwrap();
        let s = manager.schema().clone();
        let cell = |text: &str, width: Option<u32>| {
            let attrs = width.map(|w| {
                let mut a = Attrs::new();
                a.insert("colwidth".into(), serde_json::json!([w]));
                a
            });
            let para = s
                .node(
                    "paragraph",
                    None,
                    Fragment::from(vec![s.text(text, vec![])]),
                    vec![],
                )
                .unwrap();
            s.node("tableCell", attrs, Fragment::from(vec![para]), vec![])
                .unwrap()
        };
        let table_of = |cells: Vec<Node>| {
            let row = s
                .node("tableRow", None, Fragment::from(cells), vec![])
                .unwrap();
            s.node("table", None, Fragment::from(vec![row]), vec![])
                .unwrap()
        };
        let mixed = table_of(vec![cell("a", Some(120)), cell("b", None)]);
        assert_eq!(
            column_tracks(&mixed, None),
            "120px minmax(min-content,auto)"
        );
        // Resizing the last column without a width: the room still goes to it.
        assert_eq!(
            column_tracks(&mixed, Some((1, px(90.0)))),
            "120px minmax(90px,auto)"
        );
        let all = table_of(vec![cell("a", Some(120)), cell("b", Some(80))]);
        assert_eq!(column_tracks(&all, None), "120px minmax(80px,auto)");
        // Drawn wider than its width, or without one, the last column takes
        // the room left: narrowing it shows nothing, a drag saves nothing.
        assert!(stretched(&all, 1, px(200.0)) && stretched(&mixed, 1, px(200.0)));
        // As wide as its width (the table overflows), narrowing it shows.
        assert!(!stretched(&all, 1, px(80.0)));
        assert!(!stretched(&all, 0, px(200.0)));
        let first_unsized = table_of(vec![cell("a", None), cell("b", Some(80))]);
        assert!(!stretched(&first_unsized, 1, px(200.0)));
        assert!(!stretched(
            &table(vec![tr(vec![td("a"), td("b")])]),
            1,
            px(200.0)
        ));
        assert_eq!(
            column_tracks(&all, Some((0, px(150.0)))),
            "150px minmax(80px,auto)"
        );
    }

    #[test]
    fn cells_are_placed_at_their_slots() {
        let t = table(vec![
            tr(vec![tds("a", 2, 1), tds("b", 1, 2)]),
            tr(vec![td("c"), td("d")]),
        ]);
        let placed = CellPlacements::of(&t, &cell_blocks(&t, 1, 10));
        assert_eq!(placed.get(10), Some((1, 3, 1, 2)));
        assert_eq!(placed.get(11), Some((3, 4, 1, 3)));
        assert_eq!(placed.get(12), Some((1, 2, 2, 3)));
        assert_eq!(placed.get(13), Some((2, 3, 2, 3)));
    }

    #[test]
    fn typing_outside_a_table_neither_maps_it_nor_places_its_cells_again() {
        use std::cell::Cell;

        use nsh_core::element::{create_root, reactive::Runtime};

        const TABLE: u64 = 1;
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let tree: Rc<RefCell<Tree>> = Rc::default();
        let d = doc(vec![
            p("before"),
            grid(&[&["a", "b", "c"], &["d", "e", "f"], &["g", "h", "i"]]),
        ]);
        let st = Rc::new(RefCell::new(at(d.clone(), 2)));
        // What the view does with a document: the walk gives the table's
        // cells their blocks, then its block its node (`each` gives it
        // only a node that is not the one it has).
        let table_item = |d: &Node| {
            let node = first_table(d);
            tree.borrow_mut()
                .children
                .insert(TABLE, cell_blocks(&node, TABLE, 10));
            BlockItem {
                id: TABLE,
                node,
                parent: DOC,
            }
        };
        let item = signal(table_item(&d));
        let give = |d: &Node| {
            *st.borrow_mut() = at(d.clone(), 2);
            let next = table_item(d);
            if item.get_untracked() != next {
                item.set(next);
            }
        };
        let placed = || PLACED.with(Cell::get);
        let before = placed();
        TableMap::reset_compute_count();
        let runs: Rc<Vec<Cell<usize>>> = Rc::new((0..9).map(|_| Cell::new(0)).collect());
        let (owner, cells) = create_root(|| {
            let memo = table_memo(item.read_only(), tree.clone(), st.clone());
            let placements = memo.placements;
            (0..9)
                .map(|i| {
                    let runs = runs.clone();
                    computed(move || {
                        runs[i].set(runs[i].get() + 1);
                        placements.with(|p| p.get(10 + i as u64))
                    })
                })
                .collect::<Vec<_>>()
        });
        let read = || cells.iter().map(|c| c.get()).collect::<Vec<_>>();
        let reruns = || runs.iter().map(Cell::get).sum::<usize>();
        assert_eq!(read()[4], Some((2, 3, 2, 3)));
        assert_eq!((placed() - before, reruns()), (1, 9));
        assert_eq!(TableMap::compute_count(), 1);

        // Typing before the table: its node, and so its block, stays.
        // Nothing maps the table or places a cell.
        let outside = typed_at(&d, 2);
        assert!(first_table(&outside).ptr_eq(&first_table(&d)));
        give(&outside);
        read();
        assert_eq!((placed() - before, reruns()), (1, 9));
        assert_eq!(TableMap::compute_count(), 1);

        // Typing in a cell: the table is mapped once, and its cells, which
        // stay where they were, are not placed again.
        let inside = typed_at(&outside, in_cell(&outside, "e"));
        give(&inside);
        assert_eq!(read()[4], Some((2, 3, 2, 3)));
        assert_eq!((placed() - before, reruns()), (2, 9));
        assert_eq!(TableMap::compute_count(), 2);

        // A change of its shape moves the cells it moves.
        let merged = doc(vec![
            p("xbefore"),
            table(vec![
                tr(vec![tds("a", 2, 1), td("c")]),
                tr(vec![td("d"), td("xe"), td("f")]),
                tr(vec![td("g"), td("h"), td("i")]),
            ]),
        ]);
        give(&merged);
        let now = read();
        assert_eq!(now[0], Some((1, 3, 1, 2)));
        assert_eq!(now[1], Some((3, 4, 1, 2)));
        assert_eq!(placed() - before, 3);
        assert_eq!(TableMap::compute_count(), 3);
        owner.dispose();
    }

    #[test]
    fn whole_table_cell_selection_contains_cell_zero_extra_computes() {
        let d = doc(vec![grid(&[
            &["a0", "a1", "a2", "a3"],
            &["b0", "b1", "b2", "b3"],
            &["c0", "c1", "c2", "c3"],
            &["d0", "d1", "d2", "d3"],
        ])]);
        let table = first_table(&d);
        let first = crate::rich_editor::tables::test_util::cell_pos(&d, "a0");
        let last = crate::rich_editor::tables::test_util::cell_pos(&d, "d3");

        TableMap::reset_compute_count();
        let sel = CellSelection::create(&d, first, Some(last)).unwrap();
        let cells = sel.as_custom::<CellSelection>().unwrap();
        assert_eq!(TableMap::compute_count(), 1);

        let positions = cells.cell_positions();
        assert_eq!(positions.len(), 16);
        for &pos in &positions {
            assert!(cells.contains_cell(pos));
            assert!(!cells.contains_cell(pos + 1));
        }
        let mut visited = 0;
        cells.for_each_cell(|_, _| visited += 1);
        assert_eq!(visited, 16);
        assert!(cells.is_row_selection());
        assert!(cells.is_col_selection());
        let _ = cells.rect();
        assert_eq!(cells.positions(), positions.as_slice());
        assert_eq!(table.child_count(), 4);
        assert_eq!(TableMap::compute_count(), 1);
    }

    #[test]
    fn typing_inside_table_with_fix_table_can_and_view_computes_once() {
        use crate::rich_editor::{
            state::{EditorStateConfig, TextSelection},
            tables::{
                commands::{
                    HeaderKind, add_column_after, add_column_before, add_row_after, add_row_before,
                    delete_column, delete_row, merge_cells, set_cell_attr, split_cell,
                    toggle_header,
                },
                fix_tables_plugin,
            },
        };

        let d = doc(vec![grid(&[&["a", "b"], &["c", "d"]])]);
        let pos = in_cell(&d, "a");
        let state = EditorState::create(
            EditorStateConfig::new(schema())
                .doc(d.clone())
                .selection(TextSelection::create(&d, pos, None))
                .plugins(vec![fix_tables_plugin()]),
        )
        .unwrap();

        let mut tr = state.tr();
        tr.insert_text("x", Some(pos), None);

        TableMap::reset_compute_count();
        let next = state.apply(tr).unwrap();

        let cmds: [BoxCommand; 10] = [
            add_column_before(),
            add_column_after(),
            delete_column(),
            add_row_before(),
            add_row_after(),
            delete_row(),
            merge_cells(),
            split_cell(),
            toggle_header(HeaderKind::Row),
            set_cell_attr("colwidth".into(), Value::Null),
        ];
        for cmd in &cmds {
            let _ = cmd(&next, None);
        }

        let table = first_table(next.doc());
        let mut tree = Tree::default();
        tree.children.insert(1, cell_blocks(&table, 1, 10));
        let latest: Rc<RefCell<Option<Rc<TableData>>>> = Rc::default();
        let data = TableData::ensure(&latest, &tree, &next, 1, &table);
        assert_eq!(data.rects.len(), 4);
        assert_eq!(TableMap::compute_count(), 1);
    }

    #[test]
    fn typing_outside_table_computes_zero() {
        use crate::rich_editor::{
            state::{EditorStateConfig, TextSelection},
            tables::fix_tables_plugin,
        };

        let d = doc(vec![p("before"), grid(&[&["a", "b"], &["c", "d"]])]);
        let state = EditorState::create(
            EditorStateConfig::new(schema())
                .doc(d.clone())
                .selection(TextSelection::create(&d, 2, None))
                .plugins(vec![fix_tables_plugin()]),
        )
        .unwrap();
        let table = first_table(state.doc());
        let mut tree = Tree::default();
        tree.children.insert(1, cell_blocks(&table, 1, 10));
        let latest: Rc<RefCell<Option<Rc<TableData>>>> = Rc::default();
        let _ = TableData::ensure(&latest, &tree, &state, 1, &table);

        TableMap::reset_compute_count();
        let mut tr = state.tr();
        tr.insert_text("x", Some(2), None);
        let next = state.apply(tr).unwrap();
        let next_table = first_table(next.doc());
        assert!(next_table.ptr_eq(&table));
        let _ = TableData::ensure(&latest, &tree, &next, 1, &next_table);
        assert_eq!(TableMap::compute_count(), 0);
    }

    #[test]
    fn cell_selection_drag_steps_on_unchanged_doc_compute_once() {
        use crate::rich_editor::tables::cell_selection_between;

        let d = doc(vec![grid(&[
            &["a0", "a1", "a2"],
            &["b0", "b1", "b2"],
            &["c0", "c1", "c2"],
        ])]);
        let mut state = at(d.clone(), in_cell(&d, "a0"));
        let anchor = in_cell(&d, "a0");

        TableMap::reset_compute_count();
        for target in ["a1", "b1", "b2", "c2"] {
            let sel = cell_selection_between(&state, anchor, in_cell(&d, target)).unwrap();
            let mut tr = state.tr();
            tr.set_selection(sel);
            state = state.apply(tr).unwrap();
        }
        assert_eq!(TableMap::compute_count(), 1);
    }

    #[test]
    fn layout_of_with_table_data_computes_zero_extra() {
        let d = doc(vec![grid(&[&["a", "b"], &["c", "d"]])]);
        let state = at(d.clone(), in_cell(&d, "a"));
        let table = first_table(&d);
        let cells = cell_blocks(&table, 1, 10);
        let mut tree = Tree::default();
        tree.positions.insert(1, (0, 0));
        let mut row_pos = 0;
        let mut next_id = 10;
        for row in table.content().iter() {
            let mut cell_pos = row_pos + 1;
            for cell in row.content().iter() {
                tree.positions.insert(next_id, (1 + cell_pos, 0));
                next_id += 1;
                cell_pos += cell.node_size();
            }
            row_pos += row.node_size();
        }
        tree.children.insert(1, cells);

        let mut geo = Geometry::default();
        geo.frames.insert(
            1,
            (
                None,
                Bounds::new(Point::new(px(0.0), px(0.0)), Size::new(px(200.0), px(80.0))),
            ),
        );
        for (i, id) in (10..14).enumerate() {
            let x = px((i % 2) as f32 * 100.0);
            let y = px((i / 2) as f32 * 40.0);
            geo.frames.insert(
                id,
                (
                    Some(1),
                    Bounds::new(Point::new(x, y), Size::new(px(100.0), px(40.0))),
                ),
            );
        }

        let latest: Rc<RefCell<Option<Rc<TableData>>>> = Rc::default();
        let data = TableData::ensure(&latest, &tree, &state, 1, &table);

        TableMap::reset_compute_count();
        let layout = layout_of(&tree, &geo, &state, 1, &table, Some(&data)).unwrap();
        assert_eq!(layout.cols.len(), 2);
        assert_eq!(layout.rows.len(), 2);
        assert_eq!(TableMap::compute_count(), 0);
    }

    /// Keystroke cost on a 128x8 table across fix_tables, placements,
    /// column_tracks, grips, and layout_of. Run with `--ignored --nocapture`
    /// in release for the numbers.
    #[test]
    #[ignore = "a benchmark"]
    fn bench_table_map_keystroke() {
        use std::time::Instant;

        use crate::rich_editor::{
            state::{EditorStateConfig, TextSelection},
            tables::{fix_tables, fix_tables_plugin},
        };

        let (rows, cols) = (128, 8);
        let t = table(
            (0..rows)
                .map(|r| tr((0..cols).map(|c| td(&format!("r{r}c{c}"))).collect()))
                .collect(),
        );
        let d = doc(vec![p("before"), t]);
        let pos = in_cell(&d, "r64c4");
        let base_state = EditorState::create(
            EditorStateConfig::new(schema())
                .doc(d.clone())
                .selection(TextSelection::create(&d, pos, None))
                .plugins(vec![fix_tables_plugin()]),
        )
        .unwrap();
        let mut tr = base_state.tr();
        tr.insert_text("x", Some(pos), None);
        let typed_state = base_state.apply(tr).unwrap();
        let typed = typed_state.doc().clone();
        let table = first_table(&typed);
        let table_start = typed.child(0).node_size() + 1;
        let cells = cell_blocks(&table, 1, 10);

        let mut tree = Tree::default();
        tree.positions.insert(1, (table_start - 1, 0));
        let mut geo = Geometry::default();
        geo.frames.insert(
            1,
            (
                None,
                Bounds::new(Point::default(), Size::new(px(800.0), px(4096.0))),
            ),
        );
        let mut positions = Vec::new();
        let mut row_pos = 0;
        let mut id = 10u64;
        for (r, row) in table.content().iter().enumerate() {
            let mut cell_pos = row_pos + 1;
            for (c, cell) in row.content().iter().enumerate() {
                positions.push(cell_pos);
                tree.positions.insert(id, (table_start + cell_pos, 0));
                tree.by_pos.push((table_start + cell_pos, id));
                geo.frames.insert(
                    id,
                    (
                        Some(1),
                        Bounds::new(
                            Point::new(px(c as f32 * 100.0), px(r as f32 * 32.0)),
                            Size::new(px(100.0), px(32.0)),
                        ),
                    ),
                );
                id += 1;
                cell_pos += cell.node_size();
            }
            row_pos += row.node_size();
        }
        tree.children.insert(1, cells.clone());
        let active_rel = positions[64 * cols + 4];
        let active_id = 10 + (64 * cols + 4) as u64;

        let rounds = 20u32;
        let time = |f: &mut dyn FnMut()| {
            let start = Instant::now();
            for _ in 0..rounds {
                f();
            }
            start.elapsed() / rounds
        };

        let old = time(&mut || {
            let _ = fix_tables(&typed_state, Some(&base_state));
            let map = TableMap::compute(&table);
            for &p in &positions {
                let at = typed.resolve(table_start + p).unwrap();
                std::hint::black_box((at.depth, map.try_find_cell(p)));
            }
            std::hint::black_box(column_tracks(&table, None));
            std::hint::black_box(TableMap::get(&table).try_find_cell(active_rel));
            std::hint::black_box(layout_of(&tree, &geo, &typed_state, 1, &table, None));
        });

        let new = time(&mut || {
            let fresh = EditorState::create(
                EditorStateConfig::new(schema())
                    .doc(typed.clone())
                    .selection(TextSelection::create(
                        &typed,
                        table_start + active_rel + 2,
                        None,
                    )),
            )
            .unwrap();
            let _ = fix_tables(&fresh, Some(&base_state));
            let latest: Rc<RefCell<Option<Rc<TableData>>>> = Rc::default();
            let data = TableData::ensure(&latest, &tree, &fresh, 1, &table);
            std::hint::black_box(column_tracks_with(&table, &data.widths, None));
            std::hint::black_box(data.rects.get(&active_id));
            std::hint::black_box(layout_of(&tree, &geo, &fresh, 1, &table, Some(&data)));
        });

        eprintln!("{rows}x{cols} keystroke: old={old:?} new={new:?}");
    }

    #[test]
    #[ignore = "a benchmark"]
    fn bench_table_cell_selection() {
        use std::time::Instant;

        let (rows, cols) = (128, 8);
        let t = table(
            (0..rows)
                .map(|r| tr((0..cols).map(|c| td(&format!("r{r}c{c}"))).collect()))
                .collect(),
        );
        let d = doc(vec![t]);
        let table = first_table(&d);
        let table_start = 1;
        let mut cell_positions = Vec::with_capacity(rows * cols);
        let mut tree = Tree::default();
        let mut geo = Geometry::default();
        geo.frames.insert(
            1,
            (
                None,
                Bounds::new(Point::default(), Size::new(px(800.0), px(4096.0))),
            ),
        );
        let mut row_pos = 0;
        let mut id = 10u64;
        for (r, row) in table.content().iter().enumerate() {
            let mut pos = row_pos + 1;
            for (c, cell) in row.content().iter().enumerate() {
                let abs = table_start + pos;
                cell_positions.push(abs);
                tree.by_pos.push((abs, id));
                geo.frames.insert(
                    id,
                    (
                        Some(1),
                        Bounds::new(
                            Point::new(px(c as f32 * 100.0), px(r as f32 * 32.0)),
                            Size::new(px(100.0), px(32.0)),
                        ),
                    ),
                );
                id += 1;
                pos += cell.node_size();
            }
            row_pos += row.node_size();
        }

        let rounds = 20u32;
        let time = |f: &mut dyn FnMut()| {
            let start = Instant::now();
            for _ in 0..rounds {
                f();
            }
            start.elapsed() / rounds
        };

        for (label, anchor, head) in [
            ("2x2", cell_positions[0], cell_positions[cols + 1]),
            (
                "whole",
                cell_positions[0],
                cell_positions[cell_positions.len() - 1],
            ),
        ] {
            let old = time(&mut || {
                let map = TableMap::get(&table);
                let rect = map.rect_between(anchor - table_start, head - table_start);
                for &abs in &cell_positions {
                    let m = TableMap::get(&table);
                    let r = m.rect_between(anchor - table_start, head - table_start);
                    let found = m
                        .cells_in_rect(r)
                        .into_iter()
                        .any(|p| table_start + p == abs);
                    std::hint::black_box(found);
                }
                let box_union = map
                    .cells_in_rect(rect)
                    .into_iter()
                    .filter_map(|p| {
                        let cid = tree.id_at(table_start + p)?;
                        Some(geo.frames.get(&cid)?.1)
                    })
                    .reduce(|a, b| a.union(&b));
                std::hint::black_box(box_union);
            });

            let new = time(&mut || {
                let sel = CellSelection::create(&d, anchor, Some(head)).unwrap();
                let cells = sel.as_custom::<CellSelection>().unwrap();
                for &abs in &cell_positions {
                    std::hint::black_box(cells.contains_cell(abs));
                }
                let box_union = cells
                    .positions()
                    .iter()
                    .filter_map(|&p| {
                        let cid = tree.id_at(p)?;
                        Some(geo.frames.get(&cid)?.1)
                    })
                    .reduce(|a, b| a.union(&b));
                std::hint::black_box(box_union);
            });

            eprintln!("{rows}x{cols} cell_selection ({label}): old={old:?} new={new:?}");
        }
    }

    #[test]
    #[ignore = "a benchmark"]
    fn bench_table_can_toolbar() {
        use std::time::Instant;

        use crate::rich_editor::{
            state::{EditorStateConfig, TextSelection},
            tables::commands::{
                HeaderKind, add_column_after, add_column_before, add_row_after, add_row_before,
                delete_column, delete_row, merge_cells, split_cell, toggle_header,
            },
        };

        let (rows, cols) = (128, 8);
        let t = table(
            (0..rows)
                .map(|r| tr((0..cols).map(|c| td(&format!("r{r}c{c}"))).collect()))
                .collect(),
        );
        let d = doc(vec![t]);
        let pos = in_cell(&d, "r64c4");
        let cmds: [BoxCommand; 9] = [
            add_column_before(),
            add_column_after(),
            delete_column(),
            add_row_before(),
            add_row_after(),
            delete_row(),
            merge_cells(),
            split_cell(),
            toggle_header(HeaderKind::Row),
        ];

        let rounds = 20u32;
        let start = Instant::now();
        for _ in 0..rounds {
            let state = EditorState::create(
                EditorStateConfig::new(schema())
                    .doc(d.clone())
                    .selection(TextSelection::create(&d, pos, None)),
            )
            .unwrap();
            for cmd in &cmds {
                std::hint::black_box(cmd(&state, None));
            }
        }
        let elapsed = start.elapsed() / rounds;
        eprintln!("{rows}x{cols} 9x toolbar can(): {elapsed:?}");
    }

    #[test]
    fn edges_fill_what_no_cell_gives() {
        let e = edges(
            &[Some(px(0.0)), None, Some(px(200.0))],
            &[None, Some(px(200.0)), Some(px(300.0))],
            px(0.0),
            px(300.0),
        );
        assert_eq!(
            e[0],
            (px(0.0), px(0.0) + (px(300.0) - px(0.0)) * (1.0 / 3.0))
        );
        assert_eq!(e[1].1, px(200.0));
        assert_eq!(e[2], (px(200.0), px(300.0)));
        assert_eq!(index_at(&e, px(250.0)), Some(2));
        assert_eq!(index_at(&e, px(-5.0)), Some(0));
    }
}
