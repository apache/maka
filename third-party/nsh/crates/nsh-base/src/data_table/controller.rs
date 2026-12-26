//! The table's controller: its state (the columns' layout, the selection),
//! the revisions bindings subscribe to, the windows of rows and columns
//! made, and what presses, keys, drags, props and the ref do to them.

use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
    time::Duration,
};

use nsh_core::{
    PressEvent, TextLineBreak,
    element::{ElementRef, Os},
    keymap::{Modifiers, When},
    prelude::*,
};
use rustc_hash::FxHashMap;

use super::{
    DataTableCellClass, DataTableCellPosition, DataTableCellRange, DataTableColumn,
    DataTableColumnPress, DataTableContextMenu, DataTableDump, DataTableEvent, DataTablePress,
    DataTableProps, DataTableRange, DataTableSelection, DataTableSort, DataTableSortDirection,
    DataTableTarget,
    axis::{Anchor, Axis},
    columns::{Columns, Spec},
    selection::{self, Move, Nav, Selectable, Selection},
};
use crate::window::RowWindow;

/// A column's width unless it says another.
const DEFAULT_WIDTH: f32 = 120.0;
/// The narrowest and widest a column is unless it says otherwise.
const MIN_WIDTH: f32 = 20.0;
const MAX_WIDTH: f32 = 1200.0;
/// The room a sortable title keeps for its indicator.
pub(crate) const SORT_WIDTH: f32 = 20.0;
/// Rows around the view that fitting a column measures, at most.
const FIT_ROWS: usize = 500;
/// Rows copied from a column or a rectangular range, at most.
const COPY_ROWS: usize = 100_000;
/// A drag of a title moves its column once the pointer is this far from
/// where it went down.
pub(crate) const MOVE_SLOP: f32 = 4.0;
/// The longest between two presses of a resize handle that fit its column.
const DOUBLE_PRESS: Duration = Duration::from_millis(400);

/// What the layout and the windows need of the table, read at one moment.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Geo {
    pub(crate) row_height: f32,
    /// The height of all the title rows.
    pub(crate) header: f32,
    /// The width of the row header column.
    pub(crate) lead: f32,
    /// The width of the columns fixed at the start.
    pub(crate) fixed: f32,
    /// The width of the columns fixed at the end.
    pub(crate) end: f32,
    /// The rows' axis: the rows' extent and the height below the titles.
    pub(crate) y: Axis,
    /// The scrolling columns' axis: their extent and the width between the
    /// fixed columns.
    pub(crate) x: Axis,
    /// The content offsets (the scroll offsets, scaled).
    pub(crate) cx: f64,
    pub(crate) cy: f64,
    /// The width the vertical scroll bar takes at the right: a terminal's
    /// column of Cells once the rows overflow, where the core lays the
    /// scroll view's content out beside its bar; the cells leave it free,
    /// as the bar is not drawn over content. Elsewhere none, the bar lying
    /// over the rows.
    pub(crate) bar: f32,
}

impl Geo {
    pub(super) fn scroll_offset(&self) -> Point<Points> {
        point(px(self.cx as f32), px(self.cy as f32))
    }

    /// The width the columns are shown in: the fixed ones and the view of
    /// the scrolling ones between them.
    pub(crate) fn columns_view(&self) -> f64 {
        self.fixed as f64 + self.x.viewport + self.end as f64
    }
}

/// The state that is not a signal.
pub(crate) struct State {
    pub(crate) columns: Columns,
    pub(crate) defs: Vec<DataTableColumn>,
    pub(crate) selection: Selection,
    /// The row and column a context menu was asked for.
    pub(crate) active: Option<(Option<usize>, Option<usize>)>,
    /// The width of a digit in the font, for the row header's width.
    digit: Option<(String, f32)>,
    /// Definition indexes still waiting for text to fit.
    pending_fits: Vec<usize>,
    reported_rows: Option<Range<usize>>,
    reported_cols: Option<Range<usize>>,
    /// The row count `onLoadMore` fired at, until the count changes. Not also
    /// until `hasMore` turns true again: an app that turns it off during a load
    /// would repeat a failing one without end.
    load_more_at: Option<usize>,
}

/// A drag of a title that moves its column.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MoveDrag {
    /// The display index of the column.
    pub(crate) from: usize,
    /// The display index it would drop at.
    pub(crate) to: usize,
    /// Moved far enough to be a drag.
    pub(crate) moving: bool,
}

pub(crate) type CellMarks = (
    Option<(usize, usize)>,
    Option<usize>,
    Option<(usize, usize)>,
);
pub(crate) type RowMarks = (Option<usize>, Option<usize>);

#[derive(Clone)]
pub(crate) struct Dt {
    pub(crate) props: DataTableProps,
    pub(crate) cx: Scope<DataTableEvent>,
    pub(crate) st: Rc<RefCell<State>>,
    /// The columns, their widths or the sizes changed.
    pub(crate) layout_rev: Signal<u64>,
    /// The data or what is drawn over it (selection, hover) changed.
    pub(crate) data_rev: Signal<u64>,
    /// The sequence of the columns' keys changed.
    columns_rev: Signal<u64>,
    /// Cell/column selection and cell menu target; unchanged on row selection.
    pub(crate) cell_marks: Signal<CellMarks>,
    pub(crate) cell_range: Signal<Option<DataTableCellRange>>,
    /// Row selection and row menu target; unchanged on cell/column selection.
    pub(crate) row_marks: Signal<RowMarks>,
    // Native scroll reports can arrive several wheel events behind.
    pub(super) wheel_x: Signal<Option<Points>>,
    pub(super) wheel_y: Signal<Option<Points>>,
    pub(crate) scroll_x: Signal<Points>,
    pub(crate) scroll_y: Signal<Points>,
    pub(crate) viewport: Signal<Size<Points>>,
    /// The width of the hit layer's content, inside its scroll view: less
    /// than the viewport's by the column a terminal's bar takes.
    pub(crate) rows_width: Signal<Option<Points>>,
    pub(crate) hover: Signal<Option<usize>>,
    /// The cursor the app's views in the hovered custom cell set, which
    /// the hit layer shows: the platforms pick the cursor from the hit
    /// layer, over the body that takes no pointer (#4971).
    pub(crate) cell_cursor: Signal<Cursor>,
    pub(crate) focused: Signal<bool>,
    /// Whether Tab and Shift+Tab have no cell to move to (`Nav::tab`), so
    /// they are left unbound and move the focus out of the table.
    pub(crate) tab_edges: Signal<(bool, bool)>,
    /// The hit layer: the view that holds the platform focus.
    pub(crate) hit: ElementRef,
    pub(crate) column_drag: Signal<Option<MoveDrag>>,
    pub(crate) vscroll: ElementRef,
    pub(crate) hscroll: ElementRef,
    pub(crate) strip: ElementRef,
    /// Scroll offsets are followed from an anchor (`axis.rs`): where the
    /// scroll bar is not dragged, so a scaled axis moves as far as a finger.
    anchored: bool,
    anchor_x: Signal<Anchor>,
    anchor_y: Signal<Anchor>,
    // Web desktop wheels follow one-to-one; explicit drags still span the
    // entire range. Touch idioms retain their existing anchored physics.
    pub(super) web_desktop: bool,
    drag_x: Signal<Option<Anchor>>,
    drag_y: Signal<Option<Anchor>>,
    /// The content offset an animated explicit scroll is headed to, until
    /// it comes to rest there.
    scroll_goal_y: Rc<Cell<Option<f64>>>,
    rows_window: RowWindow,
    cols_window: RowWindow,
    /// The width a resize drag started from.
    resizing: Rc<RefCell<Option<(usize, f32)>>>,
    /// The column whose handle was last pressed without a drag, and when:
    /// a second press within `DOUBLE_PRESS` fits the column.
    handle_tap: Rc<RefCell<Option<(usize, nsh_core::time::Instant)>>>,
    /// What the last press of a row, cell or title hit, and its clicks as
    /// reported: the platform counts presses in a row wherever they land,
    /// so a press of another target starts over at one ([`Dt::clicks_on`]).
    last_press: Rc<Cell<Option<(Hit, u32)>>>,
    /// The cells `renderCell` draws, which the hit layer passes presses
    /// on to ([`Dt::press_with`]).
    pub(crate) custom_cells: Rc<RefCell<CustomCells>>,
    /// The cell `renderCell` draws that the hit layer last passed the
    /// pointer on to ([`Dt::hover_at`]).
    hovered_cell: Rc<Cell<Option<(u64, ElementRef)>>>,
    /// `cellClasses` by row and column: every cell on screen asks.
    cell_classes: Memo<FxHashMap<(u32, u32), SharedString>>,
}

/// A cell `renderCell` draws: its view, and the row and column it shows
/// now (its view is reused for others as the table scrolls).
#[derive(Clone, Copy)]
pub(crate) struct CustomCell {
    pub(crate) view: ElementRef,
    pub(crate) row: Memo<Option<usize>>,
    pub(crate) def: Memo<Option<usize>>,
}

/// The cells `renderCell` draws, by a key of their own.
#[derive(Default)]
pub(crate) struct CustomCells {
    cells: Vec<(u64, CustomCell)>,
    next: u64,
}

impl CustomCells {
    pub(crate) fn add(&mut self, cell: CustomCell) -> u64 {
        self.next += 1;
        self.cells.push((self.next, cell));
        self.next
    }

    pub(crate) fn remove(&mut self, key: u64) {
        self.cells.retain(|(k, _)| *k != key);
    }

    /// The key and view of the cell showing `row` of column `def`.
    fn showing(&self, row: usize, def: usize) -> Option<(u64, ElementRef)> {
        self.cells.iter().find_map(|(k, c)| {
            (c.row.get_untracked() == Some(row) && c.def.get_untracked() == Some(def))
                .then_some((*k, c.view))
        })
    }
}

pub(super) fn secondary_modifier(modifiers: Modifiers) -> bool {
    if matches!(os(), Os::Ios | Os::MacOs) {
        modifiers.cmd
    } else {
        modifiers.ctrl
    }
}

/// Whether `selection` names a column that is hidden (no place on screen).
fn shows_hidden_column(selection: Selection, columns: &Columns) -> bool {
    let hidden = |c: usize| columns.display_of(c).is_none();
    match selection {
        Selection::Column(c) => hidden(c),
        Selection::Cell(_, c) => hidden(c),
        Selection::Range(range) => {
            hidden(range.start.column as usize)
                || hidden(range.end.column as usize)
                || range
                    .active
                    .is_some_and(|active| hidden(active.column as usize))
        }
        Selection::None | Selection::Row(_) => false,
    }
}

fn spec_of(column: &DataTableColumn) -> Spec {
    let min = column.min_width.map_or(MIN_WIDTH, |w| w.0).max(0.0);
    let max = column.max_width.map_or(MAX_WIDTH, |w| w.0).max(min);
    Spec {
        width: column
            .width
            .filter(|w| !w.0.is_nan())
            .map_or(DEFAULT_WIDTH, |w| w.0),
        min,
        max,
        fixed: column.fixed,
        grow: column
            .grow
            .filter(|g| g.is_finite())
            .map_or(0.0, |g| g.max(0.0)),
        hidden: column.hidden,
    }
}

impl Dt {
    pub(crate) fn new(props: DataTableProps, cx: Scope<DataTableEvent>) -> Dt {
        let classes = props.cell_classes;
        let cell_classes = computed(move || classes.with(|list| index_cell_classes(list)));
        let dt = Dt {
            props,
            cx,
            st: Rc::new(RefCell::new(State {
                columns: Columns::default(),
                defs: Vec::new(),
                selection: Selection::None,
                active: None,
                digit: None,
                pending_fits: Vec::new(),
                reported_rows: None,
                reported_cols: None,
                load_more_at: None,
            })),
            layout_rev: signal(0),
            data_rev: signal(0),
            columns_rev: signal(0),
            cell_marks: signal((None, None, None)),
            cell_range: signal(None),
            row_marks: signal((None, None)),
            wheel_x: signal(None),
            wheel_y: signal(None),
            scroll_x: signal(Points::ZERO),
            scroll_y: signal(Points::ZERO),
            viewport: signal(Size::default()),
            rows_width: signal(None),
            hover: signal(None),
            cell_cursor: signal(Cursor::Auto),
            focused: signal(false),
            tab_edges: signal((true, true)),
            hit: element_ref(),
            column_drag: signal(None),
            vscroll: element_ref(),
            hscroll: element_ref(),
            strip: element_ref(),
            // A terminal's pointer is a mouse that drags the bar, as a
            // desktop's does.
            anchored: (!nsh_core::element::is_desktop()
                || nsh_core::element::os() == nsh_core::platform::Os::Web)
                && !crate::terminal::is_terminal(),
            anchor_x: signal(Anchor::default()),
            anchor_y: signal(Anchor::default()),
            web_desktop: nsh_core::element::is_desktop()
                && nsh_core::element::os() == nsh_core::platform::Os::Web,
            drag_x: signal(None),
            drag_y: signal(None),
            scroll_goal_y: Rc::default(),
            // Rows are short, columns wide: a window of columns reaches
            // less far.
            rows_window: RowWindow::following(4),
            cols_window: RowWindow::following(1),
            resizing: Rc::default(),
            handle_tap: Rc::default(),
            last_press: Rc::default(),
            custom_cells: Rc::default(),
            hovered_cell: Rc::default(),
            cell_classes,
        };
        dt.sync_columns();
        dt.sync_room();
        dt.sync_auto_fit();
        dt.sync_selection();
        dt.sync_rows_axis();
        dt.report();
        dt.bind_keys();
        dt
    }

    // Revisions.

    pub(crate) fn bump_layout(&self) {
        self.layout_rev.update(|r| *r += 1);
    }

    pub(crate) fn bump_data(&self) {
        let (cell_marks, row_marks, range) = {
            let st = self.st.borrow();
            let sel_cell = match st.selection {
                Selection::Cell(r, c) => Some((r, c)),
                _ => None,
            };
            let sel_col = match st.selection {
                Selection::Column(c) => Some(c),
                _ => None,
            };
            let sel_row = match st.selection {
                Selection::Row(r) => Some(r),
                _ => None,
            };
            let active_cell = match st.active {
                Some((Some(r), Some(c))) => Some((r, c)),
                _ => None,
            };
            let active_row = match st.active {
                Some((Some(r), None)) => Some(r),
                _ => None,
            };
            let range = match st.selection {
                Selection::Range(range) => Some(range),
                _ => None,
            };
            (
                (sel_cell, sel_col, active_cell),
                (sel_row, active_row),
                range,
            )
        };
        self.cell_marks.set(cell_marks);
        self.row_marks.set(row_marks);
        self.cell_range.set(range);
        self.data_rev.update(|r| *r += 1);
    }

    // Props to state.

    /// Widths follow keys. A change in the app's key sequence replaces the
    /// dragged order; edits to the same sequence leave it alone.
    fn sync_columns(&self) {
        let dt = self.clone();
        effect(move || {
            let defs = dt.props.columns.with(Clone::clone);
            untracked(|| {
                let specs: Vec<Spec> = defs.iter().map(spec_of).collect();
                let keys_changed;
                {
                    let mut st = dt.st.borrow_mut();
                    let old = std::mem::take(&mut st.defs);
                    keys_changed = !old.iter().map(|d| &d.key).eq(defs.iter().map(|d| &d.key));
                    let index: std::collections::HashMap<&str, usize> = old
                        .iter()
                        .enumerate()
                        .map(|(i, d)| (d.key.as_str(), i))
                        .collect();
                    let by_key = |new: usize| index.get(defs[new].key.as_str()).copied();
                    st.columns = st.columns.updated(specs, by_key);
                    // A selected column keeps being the column of its key.
                    let kept = |c: usize| {
                        old.get(c)
                            .and_then(|d| defs.iter().position(|n| n.key == d.key))
                    };
                    st.selection = match st.selection {
                        Selection::Column(c) => kept(c).map_or(Selection::None, Selection::Column),
                        Selection::Cell(r, c) => {
                            kept(c).map_or(Selection::None, |c| Selection::Cell(r, c))
                        }
                        Selection::Range(range) => {
                            let remap = |cell: DataTableCellPosition| {
                                let column = kept(cell.column as usize)?;
                                Some(DataTableCellPosition::new(cell.row, column as u32))
                            };
                            match (remap(range.start), remap(range.end)) {
                                (Some(start), Some(end)) => Selection::Range(DataTableCellRange {
                                    start,
                                    end,
                                    active: range.active.and_then(remap),
                                }),
                                _ => Selection::None,
                            }
                        }
                        other => other,
                    };
                    // Keep a column context-menu mark on its column while it stays visible.
                    st.active = match st.active {
                        Some((row, Some(c))) => kept(c)
                            .filter(|&c| st.columns.display_of(c).is_some())
                            .map(|c| (row, Some(c))),
                        other => other,
                    };
                    st.pending_fits = defs
                        .iter()
                        .enumerate()
                        .filter(|(i, c)| c.auto_fit && st.columns.can_auto_fit(*i))
                        .map(|(i, _)| i)
                        .collect();
                    st.defs = defs;
                }
                // Cancel active column drags, resizes and pending double-press
                // fits because their display/definition indexes belong to the
                // previous column set.
                if dt.column_drag.get_untracked().is_some() {
                    dt.column_drag.set(None);
                }
                dt.resizing.borrow_mut().take();
                dt.handle_tap.borrow_mut().take();
                if keys_changed {
                    dt.columns_rev.update(|r| *r += 1);
                }
                dt.bump_layout();
                dt.bump_data();
                dt.fit_new_data();
            });
        });
    }

    /// The columns that grow fill the width they are shown in: the table's,
    /// less the row header and the bar a terminal keeps beside the rows.
    fn sync_room(&self) {
        let dt = self.clone();
        effect(move || {
            let width = dt.viewport.get().width.0.max(0.0);
            let bar = dt
                .rows_width
                .get()
                .map_or(0.0, |rows| (width - rows.0).max(0.0));
            let room = (width - dt.lead_width() - bar).max(0.0) as f64;
            untracked(|| {
                if dt.st.borrow_mut().columns.set_room(room) {
                    dt.bump_layout();
                }
            });
        });
    }

    /// The columns with `autoFit` fit their content once their rows come.
    fn sync_auto_fit(&self) {
        let dt = self.clone();
        effect(move || {
            dt.props.data.with(|_| ());
            dt.props.data_start.get();
            dt.props.row_count.get();
            untracked(|| dt.fit_new_data());
        });
    }

    fn fit_new_data(&self) {
        if !self.st.borrow().pending_fits.is_empty() {
            self.auto_fit(&self.visible_rows(), None);
        }
    }

    /// On scroll, wait for text to enter the view, not the far edge of
    /// the sample. Once it does, measure the same rows as `fitColumn`.
    fn auto_fit(&self, visible: &Range<usize>, previous: Option<Range<usize>>) -> bool {
        let rows = self.fit_rows(visible);
        if rows.is_empty() {
            return false;
        }
        let entering = previous.map(|old| {
            let start = visible.start.max(rows.start);
            let end = visible.end.min(rows.end);
            (start..end.min(old.start)).chain(start.max(old.end)..end)
        });
        let mut pending = std::mem::take(&mut self.st.borrow_mut().pending_fits);
        let mut fits = Vec::new();
        pending.retain(|&def| {
            if !self.st.borrow().columns.can_auto_fit(def) {
                return false;
            }
            if let Some(new_rows) = &entering
                && !new_rows
                    .clone()
                    .any(|row| !self.cell_text(row, def).is_empty())
            {
                return true;
            }
            if let Some(width) = self.measure(def, rows.clone(), true) {
                fits.push((def, width));
                return false;
            }
            true
        });
        let mut st = self.st.borrow_mut();
        st.pending_fits = pending;
        let changed = st.columns.apply_fits(&fits);
        drop(st);
        if changed {
            self.bump_layout();
        }
        changed
    }

    /// The selection follows the app's `selection`, and stays within the
    /// rows and columns there are and of a kind the table selects.
    fn sync_selection(&self) {
        let dt = self.clone();
        // A `selection` left out and `null` are both `None` here, so `None`
        // clears the table's only after a selection the app gave.
        let had = Cell::new(false);
        effect(move || {
            let given = dt.props.selection.get();
            let allowed = dt.selectable_kinds();
            untracked(|| {
                let mut changed = false;
                if had.replace(given.is_some()) || given.is_some() {
                    let next = given.map_or(Selection::None, from_public);
                    let mut st = dt.st.borrow_mut();
                    changed = st.selection != next;
                    st.selection = next;
                }
                if !dt.clamp_selection_quiet(allowed) && changed {
                    dt.bump_data();
                }
            });
        });
        let dt = self.clone();
        effect(move || {
            dt.row_count();
            dt.layout_rev.get();
            let allowed = dt.selectable_kinds();
            untracked(|| dt.clamp_selection(allowed));
        });
    }

    fn sync_rows_axis(&self) {
        if self.anchored {
            return;
        }
        let previous = Cell::new(None);
        let dt = self.clone();
        effect(move || {
            let rows = dt.row_count();
            if let Some(old) = previous.replace(Some(rows))
                && old != rows
            {
                untracked(|| dt.reproject_rows(old));
            }
        });
    }

    // A native desktop bar is proportional. Changing the row count changes
    // what its offset means, even if the scroll view itself hasn't moved.
    fn reproject_rows(&self, old_rows: usize) {
        let g = self.geo();
        let old = Axis::new(old_rows as f64 * f64::from(g.row_height), g.y.viewport);
        if !old.scaled() && !g.y.scaled() {
            return;
        }
        let goal = self.scroll_goal_y.get();
        let pending = self.wheel_y.get_untracked();
        let current = pending.unwrap_or_else(|| self.scroll_y.get_untracked());
        let content = goal.unwrap_or_else(|| {
            old.projected_content(f64::from(current.0), self.anchor_y.get_untracked())
        });
        let projection = g.y.project(content);
        self.anchor_y.set(projection);
        let y = Points(projection.scroll as f32);
        if goal.is_some() {
            self.scroll_goal_y.set(Some(projection.content));
        } else {
            if pending.is_some() {
                self.wheel_y.set(Some(y));
            }
            self.scroll_y.set(y);
            if current == y {
                return;
            }
        }
        self.vscroll
            .scroll_to(point(Points::ZERO, y), goal.is_some());
    }

    /// What presses and keys select (tracked).
    pub(crate) fn selectable_kinds(&self) -> Selectable {
        Selectable {
            rows: self.props.row_selectable.get(),
            columns: self.props.column_selectable.get(),
            cells: self.props.cell_selectable.get(),
        }
    }

    /// Whether the row header shows (tracked): `rowHeader`, else when cells
    /// select (as gpui-component's table).
    pub(crate) fn row_header_shown(&self) -> bool {
        self.props
            .row_header
            .get()
            .unwrap_or_else(|| self.props.cell_selectable.get())
    }

    fn clamp_selection(&self, allowed: Selectable) {
        let _ = self.clamp_selection_quiet(allowed);
    }

    fn clamp_selection_quiet(&self, allowed: Selectable) -> bool {
        let rows = self.row_count();
        let changed = {
            let mut st = self.st.borrow_mut();
            // A definition index, not a place: hidden columns keep theirs.
            let columns = st.defs.len();
            let mut next = selection::clamp(st.selection, allowed, rows, columns);
            if shows_hidden_column(next, &st.columns) {
                next = Selection::None;
            }
            let changed = next != st.selection;
            st.selection = next;
            changed
        };
        if changed {
            self.bump_data();
        }
        changed
    }

    // Counts and cells.

    /// How many rows there are (tracked).
    pub(crate) fn row_count(&self) -> usize {
        match self.props.row_count.get() {
            Some(n) => n as usize,
            None => self.props.data_start.get() as usize + self.props.data.with(|d| d.len()),
        }
    }

    /// The text of the cell of `row` in column `def`: empty outside the
    /// rows given (tracked).
    pub(crate) fn cell_text(&self, row: usize, def: usize) -> SharedString {
        let start = self.props.data_start.get() as usize;
        let Some(at) = row.checked_sub(start) else {
            return SharedString::default();
        };
        let st = self.st.borrow();
        let Some(column) = st.defs.get(def) else {
            return SharedString::default();
        };
        self.props.data.with(|d| {
            if at >= d.len() {
                return SharedString::default();
            }
            d.cell(at, &column.key, def).text()
        })
    }

    /// The single-line text drawn in a native cell: line breaks fold into
    /// spaces so trailing lines are not silently dropped on a one-line row,
    /// while `copy`, `dump` and `renderCell` still receive the raw text.
    /// Tracks the columns' keys too: `def` can name another column after an
    /// update of the columns alone.
    pub(crate) fn display_cell_text(&self, row: usize, def: usize) -> SharedString {
        self.columns_rev.get();
        single_line(self.cell_text(row, def))
    }

    /// A hash of every field of `row`, the ones no column shows too: what
    /// `renderCell` may read of the app's data (tracked).
    pub(crate) fn row_hash(&self, row: usize) -> u64 {
        let Some(at) = row.checked_sub(self.props.data_start.get() as usize) else {
            return 0;
        };
        self.props
            .data
            .with(|d| if at < d.len() { d.row_hash(at) } else { 0 })
    }

    /// Row `row`'s own class (`rowClasses`, tracked).
    pub(crate) fn row_class(&self, row: usize) -> Option<SharedString> {
        let at = row.checked_sub(self.props.data_start.get() as usize)?;
        self.props
            .row_classes
            .with(|c| c.get(at).filter(|c| !c.is_empty()).cloned())
    }

    /// The class `cellClasses` gives the cell of data row `row` in column
    /// `def` (tracked), from the list indexed once per change.
    pub(crate) fn cell_class(&self, row: usize, def: usize) -> Option<SharedString> {
        let row = u32::try_from(row).ok()?;
        let def = u32::try_from(def).ok()?;
        self.cell_classes.with(|map| map.get(&(row, def)).cloned())
    }

    /// Whether the cell holds a rise or a fall (tracked).
    pub(crate) fn cell_sign(&self, row: usize, def: usize) -> Option<bool> {
        let start = self.props.data_start.get() as usize;
        let at = row.checked_sub(start)?;
        let st = self.st.borrow();
        let column = st.defs.get(def)?;
        self.props
            .data
            .with(|d| (at < d.len()).then(|| d.cell(at, &column.key, def).sign())?)
    }

    fn write_cell(&self, row: usize, def: usize, out: &mut String) {
        let start = self.props.data_start.get_untracked() as usize;
        let Some(at) = row.checked_sub(start) else {
            return;
        };
        let st = self.st.borrow();
        let Some(column) = st.defs.get(def) else {
            return;
        };
        self.props.data.with_untracked(|d| {
            if at < d.len() {
                d.cell(at, &column.key, def).write_to(out);
            }
        });
    }

    /// The title of the column `def`.
    pub(crate) fn title(&self, def: usize) -> SharedString {
        self.st
            .borrow()
            .defs
            .get(def)
            .map(|c| c.title.clone().unwrap_or_else(|| c.key.clone()))
            .unwrap_or_default()
    }

    // Geometry.

    /// A body row's height: the app's, or in a terminal one Cell, so rows
    /// land on the grid's lines whatever the app gave.
    pub(crate) fn row_height(&self) -> f32 {
        crate::terminal::row_height(self.props.row_height.get())
            .0
            .max(1.0)
    }

    /// The height of one title row: the app's, or in a terminal one Cell,
    /// as a body row's: the titles stand apart by their band (a face is its
    /// fill or its line, so a row for their rule would be blank) and their
    /// type, right over the first row.
    fn header_row_height(&self) -> f32 {
        if crate::terminal::is_terminal() {
            return crate::terminal::cell_height().0.max(1.0);
        }
        self.props
            .header_height
            .get()
            .map_or_else(|| self.props.row_height.get().0.max(1.0), |h| h.0.max(1.0))
    }

    /// How many title rows there are: the group levels and the titles.
    pub(crate) fn header_levels(&self) -> usize {
        self.props.groups.with(|g| g.len()) + 1
    }

    pub(crate) fn font_css(&self) -> String {
        let family = self
            .props
            .font_family
            .get()
            .map(|f| nsh_core::css_font_families(&f))
            .filter(|f| !f.is_empty());
        let size = self.props.font_size.get().0;
        format!("{size}px {}", family.as_deref().unwrap_or("system-ui"))
    }

    /// The width of the row header column (tracked): wide enough for the
    /// biggest row number.
    pub(crate) fn lead_width(&self) -> f32 {
        if !self.row_header_shown() {
            return 0.0;
        }
        let digits = self.row_count().max(1).ilog10() as usize + 1;
        let css = self.font_css();
        let digit = {
            let mut st = self.st.borrow_mut();
            match &st.digit {
                Some((c, w)) if *c == css => *w,
                _ => {
                    let w = measure_text(&css, "0000000000").0 / 10.0;
                    st.digit = Some((css, w));
                    w
                }
            }
        };
        (digit * digits as f32).max(40.0)
    }

    /// The sizes and offsets now (tracked).
    pub(crate) fn geo(&self) -> Geo {
        self.layout_rev.get();
        let size = self.viewport.get();
        let width = size.width.0.max(0.0);
        let row_height = self.row_height();
        let header = self.header_row_height() * self.header_levels() as f32;
        let lead = self.lead_width();
        let (fixed, end, scroll_width) = {
            let st = self.st.borrow();
            (
                st.columns.fixed_width() as f32,
                st.columns.end_width() as f32,
                st.columns.scroll_width(),
            )
        };
        let y = self.rows_axis();
        // What the hit layer's scroll view keeps beside its content for its
        // bar (a terminal's column): none until laid out.
        let bar = self
            .rows_width
            .get()
            .map_or(0.0, |rows| (width - rows.0).max(0.0));
        let x = Axis::new(
            scroll_width,
            (width - lead - fixed - end - bar).max(0.0) as f64,
        );
        let cx = self.offset_on(&x, self.scroll_x.get(), self.anchor_x, self.drag_x);
        let cy = self.offset_on(&y, self.scroll_y.get(), self.anchor_y, self.drag_y);
        Geo {
            row_height,
            header,
            lead,
            fixed,
            end,
            y,
            x,
            cx,
            cy,
            bar,
        }
    }

    /// The rows' axis (tracked), whatever the table is scrolled to.
    pub(super) fn rows_axis(&self) -> Axis {
        self.layout_rev.get();
        let height = self.viewport.get().height.0.max(0.0);
        let header = self.header_row_height() * self.header_levels() as f32;
        Axis::new(
            self.row_count() as f64 * f64::from(self.row_height()),
            f64::from((height - header).max(0.0)),
        )
    }

    /// Whether the rows or the columns are longer than a scroll view can
    /// hold (tracked).
    pub(super) fn scaled(&self) -> bool {
        self.rows_axis().scaled() || {
            let st = self.st.borrow();
            st.columns.len() > 0 && Axis::new(st.columns.scroll_width(), 0.0).scaled()
        }
    }

    /// The rows in view (tracked).
    pub(crate) fn visible_rows(&self) -> Range<usize> {
        Self::rows_in(&self.geo(), self.row_count())
    }

    fn rows_in(g: &Geo, rows: usize) -> Range<usize> {
        let rh = g.row_height as f64;
        let first = ((g.cy / rh).floor().max(0.0) as usize).min(rows);
        let last = (((g.cy + g.y.viewport) / rh).ceil().max(0.0) as usize).min(rows);
        first..last.max(first)
    }

    /// The display indexes of the scrolling columns in view (tracked).
    pub(crate) fn visible_cols(&self) -> Range<usize> {
        self.cols_in(&self.geo())
    }

    fn cols_in(&self, g: &Geo) -> Range<usize> {
        let st = self.st.borrow();
        let from = st.columns.fixed_width() + g.cx;
        st.columns.visible(from, from + g.x.viewport)
    }

    /// The rows to make (tracked): those in view and a reach around them.
    pub(crate) fn row_window(&self) -> Vec<usize> {
        let rows = self.row_count();
        self.rows_window.rows(self.visible_rows(), rows).collect()
    }

    /// The scrolling columns to make, as definition indexes (tracked).
    pub(crate) fn col_window(&self) -> Vec<usize> {
        let visible = self.visible_cols();
        let st = self.st.borrow();
        let n = st.columns.len();
        let fixed = st.columns.fixed_len();
        if visible.is_empty() {
            return Vec::new();
        }
        let window = self.cols_window.rows(visible, n);
        (window.start.max(fixed)..window.end.min(st.columns.end_start()))
            .map(|d| st.columns.def(d))
            .collect()
    }

    /// Where the scrolling column at `display` starts, from the scrolling
    /// columns' start.
    pub(crate) fn scroll_start(&self, display: usize) -> f64 {
        let st = self.st.borrow();
        st.columns.start(display) - st.columns.fixed_width()
    }

    // Reporting what is in view, and loading more.

    fn report(&self) {
        let dt = self.clone();
        let reported = Cell::new(None);
        effect(move || {
            let mut g = dt.geo();
            let total = dt.row_count();
            let rows = Self::rows_in(&g, total);
            let loading = dt.props.loading.get();
            let has_more = dt.props.has_more.get();
            let threshold = dt.props.load_more_threshold.get() as usize;
            untracked(|| {
                let (previous, pending) = {
                    let st = dt.st.borrow();
                    (st.reported_rows.clone(), !st.pending_fits.is_empty())
                };
                let rows_changed = previous.as_ref() != Some(&rows);
                if rows_changed && pending && dt.auto_fit(&rows, previous) {
                    // Report the new column widths and scroll extent together.
                    g = dt.geo();
                }
                let cols = dt.cols_in(&g);
                let (cols_changed, load) = {
                    let mut st = dt.st.borrow_mut();
                    if rows_changed {
                        st.reported_rows = Some(rows.clone());
                    }
                    let cols_changed = st.reported_cols.as_ref() != Some(&cols);
                    if cols_changed {
                        st.reported_cols = Some(cols.clone());
                    }
                    if st.load_more_at != Some(total) {
                        st.load_more_at = None;
                    }
                    let near = has_more && !loading && total > 0 && rows.end + threshold >= total;
                    let load = near && st.load_more_at != Some(total);
                    if load {
                        st.load_more_at = Some(total);
                    }
                    (cols_changed, load)
                };
                if dt.cx.has_listeners() && dt.viewport.get_untracked() != Size::default() {
                    let now = (
                        g.scroll_offset(),
                        Size::new(px(g.x.total as f32), px(g.y.total as f32)),
                        Size::new(px(g.x.viewport as f32), px(g.y.viewport as f32)),
                    );
                    if reported.replace(Some(now)) != Some(now) {
                        dt.cx.emit(DataTableEvent::Scroll(now.0, now.1, now.2));
                    }
                }
                if rows_changed {
                    dt.cx
                        .emit(DataTableEvent::VisibleRowsChange(range_of(&rows)));
                }
                if cols_changed {
                    dt.cx
                        .emit(DataTableEvent::VisibleColumnsChange(range_of(&cols)));
                }
                if load {
                    dt.cx.emit(DataTableEvent::LoadMore);
                }
            });
        });
    }

    pub(crate) fn visible_rows_range(&self) -> DataTableRange {
        range_of(&untracked(|| self.visible_rows()))
    }

    pub(crate) fn visible_columns_range(&self) -> DataTableRange {
        range_of(&untracked(|| self.visible_cols()))
    }

    // Selection.

    pub(crate) fn selection(&self) -> Selection {
        self.data_rev.get();
        self.st.borrow().selection
    }

    pub(crate) fn selection_value(&self) -> Option<DataTableSelection> {
        to_public(self.st.borrow().selection)
    }

    /// Whether column `def` can be selected.
    pub(crate) fn selectable(&self, def: usize) -> bool {
        self.st
            .borrow()
            .defs
            .get(def)
            .is_none_or(|c| c.selectable.unwrap_or(true))
    }

    /// Makes `next` the selection; reports it to the app when `report`.
    fn set_selection(&self, next: Selection, report: bool) {
        let changed = {
            let mut st = self.st.borrow_mut();
            let changed = st.selection != next;
            st.selection = next;
            changed
        };
        if changed {
            self.bump_data();
            if report {
                self.cx
                    .emit(DataTableEvent::SelectionChange(to_public(next)));
            }
        }
    }

    pub(crate) fn select(&self, given: Option<DataTableSelection>, report: bool) {
        let next = given.map_or(Selection::None, from_public);
        let allowed = untracked(|| self.selectable_kinds());
        let rows = self.row_count();
        let columns = self.st.borrow().defs.len();
        // A ref's command cannot throw: a row or column the table does not
        // have leaves the selection as it is, logged.
        let (row, column) = (next.row(), next.column());
        if let Some(row) = row.filter(|&r| r >= rows) {
            log::warn!("DataTable.select: row {row} out of range (the table has {rows})");
            return;
        }
        if let Some(column) = column.filter(|&c| c >= columns) {
            log::warn!("DataTable.select: column {column} out of range (the table has {columns})");
            return;
        }
        if let Selection::Range(range) = next
            && !selection::range_in_bounds(range, rows, columns)
        {
            log::warn!("DataTable.select: cell range extends outside the table");
            return;
        }
        let hidden = {
            let st = self.st.borrow();
            shows_hidden_column(next, &st.columns)
        };
        if hidden {
            log::warn!(
                "DataTable.select: column {} is hidden",
                next.column().unwrap_or(0)
            );
            return;
        }
        self.set_selection(selection::clamp(next, allowed, rows, columns), report);
        self.reveal_selection();
    }

    fn selectable_columns(&self) -> Vec<usize> {
        let st = self.st.borrow();
        st.columns
            .order()
            .iter()
            .copied()
            .filter(|&d| st.defs.get(d).is_none_or(|c| c.selectable.unwrap_or(true)))
            .collect()
    }

    fn page_rows(&self) -> usize {
        let g = untracked(|| self.geo());
        ((g.y.viewport / g.row_height as f64).floor() as usize).max(1)
    }

    /// What the keys move the selection with, given the selectable columns.
    fn nav<'a>(&self, columns: &'a [usize]) -> Nav<'a> {
        Nav {
            selectable: untracked(|| self.selectable_kinds()),
            rows: self.row_count(),
            columns,
            page: self.page_rows(),
            wrap: self.props.loop_selection.get_untracked(),
        }
    }

    /// What Tab moves the selection with: [`Nav::tab`] reads no page, so
    /// the page, and the geometry it needs, are left out.
    fn tab_nav<'a>(&self, columns: &'a [usize]) -> Nav<'a> {
        Nav {
            selectable: untracked(|| self.selectable_kinds()),
            rows: untracked(|| self.row_count()),
            columns,
            page: 1,
            wrap: self.props.loop_selection.get_untracked(),
        }
    }

    /// Moves the selection by a key.
    fn key_move(&self, movement: Move) {
        let columns = self.selectable_columns();
        let from = self.st.borrow().selection;
        if let Some(next) = self.nav(&columns).step(from, movement) {
            self.set_selection(next, true);
            self.reveal_selection();
        }
    }

    /// Shift with an arrow, Page Up, Page Down, Home or End: moves the end
    /// of the cell range (`cellRangeSelectable`) and keeps its start, as a
    /// Shift-press does; without a cell or a range selected the key moves as
    /// it does alone.
    fn key_extend(&self, movement: Move) {
        let columns = self.selectable_columns();
        let from = self.st.borrow().selection;
        let Some(next) = self.nav(&columns).extend(from, movement) else {
            return self.key_move(movement);
        };
        self.set_selection(next, true);
        // The moving end is the one kept in view.
        let end = match next {
            Selection::Range(range) => {
                Selection::Cell(range.end.row as usize, range.end.column as usize)
            }
            other => other,
        };
        if let (Some(row), Some(def)) = (end.row(), end.column()) {
            self.reveal_row(row);
            self.reveal_column(def);
        }
    }

    /// Tab (`forward`) or Shift+Tab: the next or previous cell.
    fn tab_move(&self, forward: bool) {
        let columns = self.selectable_columns();
        let from = self.st.borrow().selection;
        if let Some(next) = self.tab_nav(&columns).tab(from, forward) {
            self.set_selection(next, true);
            self.reveal_selection();
        }
    }

    /// Recomputes `tab_edges` for the current selection. Only the focused
    /// table binds Tab: unfocused, nothing is done, and `bind_keys` brings
    /// the edges up to date when the focus comes.
    pub(crate) fn update_tab_edges(&self) {
        if !self.focused.get_untracked() {
            return;
        }
        let columns = self.selectable_columns();
        let from = self.st.borrow().selection;
        let nav = self.tab_nav(&columns);
        let edges = (
            nav.tab(from, true).is_none(),
            nav.tab(from, false).is_none(),
        );
        if self.tab_edges.get_untracked() != edges {
            self.tab_edges.set(edges);
        }
    }

    /// Enter / Return: activates the selection's row, when it has one
    /// (`onRowActivate`), or sorts a selected sortable column, as a press on
    /// its sort button does.
    fn activate_row(&self) {
        let sel = self.st.borrow().selection;
        if let Some(row) = sel.row() {
            self.cx.emit(DataTableEvent::RowActivate(row as u32));
        } else {
            self.sort_selected_column();
        }
    }

    /// Sorts the selected column, when a whole column is selected and it is
    /// sortable.
    fn sort_selected_column(&self) {
        let def = match self.st.borrow().selection {
            Selection::Column(def) => def,
            _ => return,
        };
        let sortable = self.st.borrow().defs.get(def).is_some_and(|c| c.sortable);
        if sortable {
            self.sort_next(def);
        }
    }

    fn bind_keys(&self) {
        let dt = self.clone();
        // Keep `tab_edges` up to date whenever rows, columns, selection or
        // `cellSelectable` change while focused, without rebinding keys
        // unless an edge flips.
        effect(move || {
            if !dt.focused.get() {
                return;
            }
            dt.props.cell_selectable.get();
            dt.row_count();
            dt.layout_rev.get();
            dt.data_rev.get();
            untracked(|| dt.update_tab_edges());
        });
        let dt = self.clone();
        // Tab moves between the cells everywhere, a terminal included, as
        // a spreadsheet's does (along the row, then on to the next), when
        // cells select; past the last cell, before the first, and when cells
        // do not select it is not bound and moves the focus out of the table
        // (WAI-ARIA's grid: the arrows move inside, Tab moves out). Escape
        // (with nothing selected) gives up the keyboard and the focus.
        effect(move || {
            if !dt.focused.get() {
                return;
            }
            untracked(|| dt.update_tab_edges());
            let (tab_end, tab_start) = dt.tab_edges.get();
            let moves = [
                ("up", Move::Up, true),
                ("down", Move::Down, true),
                ("left", Move::Left, true),
                ("right", Move::Right, true),
                ("pageup", Move::PageUp, true),
                ("pagedown", Move::PageDown, true),
                ("home", Move::First, true),
                ("end", Move::Last, true),
            ];
            for (keys, forward, edge) in [("tab", true, tab_end), ("shift+tab", false, tab_start)] {
                if edge {
                    continue;
                }
                let dt = dt.clone();
                on_key_with(
                    keys,
                    KeyOptions {
                        when: When::NotEditing,
                        repeat: false,
                        ..Default::default()
                    },
                    move |_| dt.tab_move(forward),
                );
            }
            // With Shift, the same keys move the end of a cell range.
            let ranges = dt.props.cell_range_selectable.get();
            for (keys, movement, repeat) in moves {
                let move_dt = dt.clone();
                on_key_with(
                    keys,
                    KeyOptions {
                        when: When::NotEditing,
                        repeat,
                        ..Default::default()
                    },
                    move |_| move_dt.key_move(movement),
                );
                if ranges {
                    let dt = dt.clone();
                    on_key_with(
                        &format!("shift+{keys}"),
                        KeyOptions {
                            when: When::NotEditing,
                            repeat,
                            ..Default::default()
                        },
                        move |_| dt.key_extend(movement),
                    );
                }
            }
            // Escape clears the selection, and with nothing selected gives
            // up the keyboard and the platform focus, so what follows the
            // focus (`focus-within:` styles) agrees with what the keys do.
            let esc = dt.clone();
            on_key_with("escape", KeyOptions::default(), move |_| {
                if esc.st.borrow().selection == Selection::None {
                    esc.give_up_focus();
                } else {
                    esc.set_selection(Selection::None, true);
                }
            });
            let copy = dt.clone();
            on_key_with(
                "mod+c",
                KeyOptions {
                    when: When::NotEditing,
                    repeat: false,
                    ..Default::default()
                },
                move |_| copy.copy_selection(),
            );
            // Enter / Return activates the focused row (its selection's
            // row), as a list's does, unless a text input or a control
            // inside the table takes the key.
            let activate = dt.clone();
            on_key_with(
                "enter",
                KeyOptions {
                    when: When::NotEditing,
                    repeat: false,
                    for_focus: true,
                    ..Default::default()
                },
                move |_| activate.activate_row(),
            );
            // Space sorts a selected column, as Enter / Return does.
            let sort = dt.clone();
            on_key_with(
                "space",
                KeyOptions {
                    when: When::NotEditing,
                    repeat: false,
                    for_focus: true,
                    ..Default::default()
                },
                move |_| sort.sort_selected_column(),
            );
        });
    }

    pub(crate) fn set_focus(&self, focused: bool) {
        if self.focused.get_untracked() != focused {
            self.focused.set(focused);
        }
    }

    /// Gives the table the keyboard and its hit layer the platform focus,
    /// as a drag over the cells does: a press elsewhere then blurs it, so
    /// its keys (the copy shortcut, the arrows) stop acting (#6664). Asked
    /// for even when `focused` is set: `DataTableApi::focus` may have set
    /// it with the platform focus elsewhere.
    pub(crate) fn take_focus(&self) {
        self.set_focus(true);
        self.hit.focus();
    }

    /// Takes the keyboard and the platform focus from the table.
    pub(crate) fn give_up_focus(&self) {
        self.set_focus(false);
        self.hit.blur();
    }

    /// Scrolls the selection into view.
    fn reveal_selection(&self) {
        let sel = self.st.borrow().selection;
        if let Some(row) = sel.row() {
            self.reveal_row(row);
        }
        if let Some(def) = sel.column() {
            self.reveal_column(def);
        }
    }

    fn reveal_row(&self, row: usize) {
        let g = untracked(|| self.geo());
        let top = row as f64 * g.row_height as f64;
        let to = g.y.reveal(g.cy, top, top + g.row_height as f64);
        if to != g.cy {
            self.scroll_rows_to(&g, to, false);
        }
    }

    fn reveal_column(&self, def: usize) {
        let g = untracked(|| self.geo());
        let target = {
            let st = self.st.borrow();
            let Some(display) = st.columns.display_of(def) else {
                return;
            };
            // Fixed columns never scroll out.
            if st.columns.is_fixed(display) {
                return;
            }
            let start = st.columns.start(display) - st.columns.fixed_width();
            (start, start + st.columns.display_width(display) as f64)
        };
        let to = g.x.reveal(g.cx, target.0, target.1);
        if to != g.cx {
            self.scroll_columns_to(&g, to, false);
        }
    }

    pub(crate) fn scroll_to_offset(&self, offset: Point<Points>, animated: bool) {
        if !offset.x.0.is_finite() || !offset.y.0.is_finite() {
            log::warn!("DataTable.scrollToOffset: both coordinates must be finite");
            return;
        }
        let g = untracked(|| self.geo());
        self.scroll_columns_to(&g, f64::from(offset.x.0), animated);
        self.scroll_rows_to(&g, f64::from(offset.y.0), animated);
    }

    pub(crate) fn scroll_to_row(&self, row: usize, animated: bool) {
        let g = untracked(|| self.geo());
        let rows = self.row_count();
        if row >= rows {
            log::warn!("DataTable.scrollToRow: row {row} out of range (the table has {rows})");
            return;
        }
        let top = row as f64 * g.row_height as f64;
        self.scroll_rows_to(&g, top, animated);
    }

    pub(crate) fn scroll_to_column(&self, key: &str, animated: bool) {
        let g = untracked(|| self.geo());
        let start = {
            let st = self.st.borrow();
            let Some(def) = st.defs.iter().position(|c| c.key == key) else {
                log::warn!("DataTable.scrollToColumn: no column `{key}`");
                return;
            };
            let Some(display) = st.columns.display_of(def) else {
                return;
            };
            if st.columns.is_fixed(display) {
                return;
            }
            st.columns.start(display) - st.columns.fixed_width()
        };
        self.scroll_columns_to(&g, start, animated);
    }

    /// The content offset scroll offset `scroll` of `axis` shows.
    fn offset_on(
        &self,
        axis: &Axis,
        scroll: Points,
        anchor: Signal<Anchor>,
        drag: Signal<Option<Anchor>>,
    ) -> f64 {
        let scroll = scroll.0 as f64;
        if let Some(a) = drag.get() {
            axis.content_offset_drag(scroll, a)
        } else if self.anchored {
            axis.content_offset_from(scroll, anchor.get())
        } else {
            axis.projected_content(scroll, anchor.get())
        }
    }

    /// Explicit desktop drags (the web scrollbar) use the whole range;
    /// wheels use the local anchor. Both start from the content now shown.
    pub(crate) fn drag_started(&self, horizontal: bool, offset: Point<Points>) {
        if horizontal {
            self.wheel_x.set(None);
        } else {
            self.wheel_y.set(None);
            self.scroll_goal_y.set(None);
        }
        if !self.web_desktop {
            return;
        }
        let (scroll, drag) = if horizontal {
            (self.scroll_x, self.drag_x)
        } else {
            (self.scroll_y, self.drag_y)
        };
        scroll.set(if horizontal { offset.x } else { offset.y });
        let g = untracked(|| self.geo());
        drag.set(Some(Anchor {
            scroll: f64::from(scroll.get_untracked().0),
            content: if horizontal { g.cx } else { g.cy },
        }));
    }

    pub(crate) fn drag_ended(&self, horizontal: bool, offset: Point<Points>) {
        if !self.web_desktop {
            return;
        }
        let (scroll, drag, anchor) = if horizontal {
            (self.scroll_x, self.drag_x, self.anchor_x)
        } else {
            (self.scroll_y, self.drag_y, self.anchor_y)
        };
        scroll.set(if horizontal { offset.x } else { offset.y });
        let g = untracked(|| self.geo());
        // Take the drag's final content before switching back to local
        // following. The subsequent rest recenters the invisible hit layer.
        anchor.set(Anchor {
            scroll: f64::from(scroll.get_untracked().0),
            content: if horizontal { g.cx } else { g.cy },
        });
        drag.set(None);
        self.rest();
    }

    /// The two axes of one touchpad event move the same viewport together.
    pub(super) fn pan_by_wheel(&self, event: &nsh_core::WheelEvent) {
        let g = untracked(|| self.geo());
        let delta = wheel_points(event, px(g.row_height));
        if delta.y != Points::ZERO {
            self.scroll_goal_y.set(None);
        }
        // A browser's scaled axes follow an anchor, not the extent's ratio.
        let anchored =
            |axis: &Axis, by: Points| self.anchored && axis.scaled() && by != Points::ZERO;
        let (anchored_x, anchored_y) = (anchored(&g.x, delta.x), anchored(&g.y, delta.y));
        if anchored_x {
            self.scroll_columns_to(&g, g.cx + f64::from(delta.x.0), false);
        }
        if anchored_y {
            self.scroll_rows_to(&g, g.cy + f64::from(delta.y.0), false);
        }
        let advance =
            |axis: &Axis, by: Points, pending: Signal<Option<Points>>, current: Signal<Points>| {
                if by == Points::ZERO {
                    return None;
                }
                let from = pending
                    .get_untracked()
                    .unwrap_or_else(|| current.get_untracked());
                let to =
                    axis.scroll_points(axis.content_offset(f64::from(from.0)) + f64::from(by.0));
                if to == from {
                    return None;
                }
                pending.set(Some(to));
                Some(to)
            };
        if !anchored_x && let Some(x) = advance(&g.x, delta.x, self.wheel_x, self.scroll_x) {
            self.hscroll.scroll_to(point(x, Points::ZERO), false);
        }
        if !anchored_y && let Some(y) = advance(&g.y, delta.y, self.wheel_y, self.scroll_y) {
            self.vscroll.scroll_to(point(Points::ZERO, y), false);
        }
    }

    /// Scrolls the rows to content offset `content` at the top.
    pub(super) fn scroll_rows_to(&self, g: &Geo, content: f64, animated: bool) {
        self.wheel_y.set(None);
        self.scroll_goal_y.set(
            (animated && !self.anchored)
                .then_some(content.clamp(0.0, (g.y.total - g.y.viewport).max(0.0))),
        );
        let y = self.offset_to(&g.y, g.cy, content, animated, self.anchor_y, self.scroll_y);
        self.vscroll
            .scroll_to(Point { x: Points::ZERO, y }, animated);
    }

    /// Scrolls the scrolling columns to content offset `content` at the
    /// start.
    fn scroll_columns_to(&self, g: &Geo, content: f64, animated: bool) {
        self.wheel_x.set(None);
        let x = self.offset_to(&g.x, g.cx, content, animated, self.anchor_x, self.scroll_x);
        self.hscroll
            .scroll_to(Point { x, y: Points::ZERO }, animated);
    }

    /// The scroll offset that shows content offset `content`, from `from`.
    /// Followed from an anchor, an animated scroll within reach moves one
    /// to one from where it is (the content glides as far as the scroll);
    /// any other takes the anchor of `content` ([`Axis::anchor_at`]),
    /// proportional in the interior with native room reserved near either
    /// end. The offset is taken at once so no frame shows the new anchor
    /// with the old offset.
    fn offset_to(
        &self,
        axis: &Axis,
        from: f64,
        content: f64,
        animated: bool,
        anchor: Signal<Anchor>,
        scroll: Signal<Points>,
    ) -> Points {
        if !self.anchored {
            // Keep the logical target alongside the rounded native offset,
            // just as when a change in row count reprojects the offset.
            if axis.scaled() {
                let projection = axis.project(content);
                anchor.set(projection);
                return Points(projection.scroll as f32);
            }
            anchor.set(Anchor::default());
        }
        if !axis.scaled() {
            return axis.scroll_points(content);
        }
        let now = scroll.get_untracked();
        if animated {
            let here = Anchor {
                scroll: now.0 as f64,
                content: from,
            };
            let to = here.scroll + (content - from);
            if (axis.content_offset_from(to, here) - content).abs() < 0.5 {
                anchor.set(here);
                return Points(to as f32);
            }
        }
        let a = axis.anchor_at(content, f64::from(nsh_core::element::pixel_ratio()));
        anchor.set(a);
        scroll.set(Points(a.scroll as f32));
        Points(a.scroll as f32)
    }

    /// A scroll came to rest: the anchor is retargeted to the content shown
    /// ([`Axis::anchor_at`]), proportional in the interior with native room
    /// reserved near either end. The scroll views move to that anchor,
    /// unseen, when they are not already there ([`settle`]).
    pub(crate) fn rest(&self) {
        if let Some(goal) = self.scroll_goal_y.get() {
            let g = untracked(|| self.geo());
            if (g.cy - goal).abs() < 0.5 {
                self.scroll_goal_y.set(None);
            }
        }
        if !self.anchored {
            return;
        }
        let g = untracked(|| self.geo());
        let ratio = f64::from(nsh_core::element::pixel_ratio());
        if g.y.scaled() && self.drag_y.get_untracked().is_none() {
            let mut a = self.anchor_y.get_untracked();
            let moved = settle(&g.y, g.cy, ratio, &mut a, self.scroll_y.get_untracked());
            self.anchor_y.set(a);
            if let Some(y) = moved {
                self.scroll_y.set(y);
                self.vscroll.scroll_to(Point { x: Points::ZERO, y }, false);
            }
        }
        if g.x.scaled() && self.drag_x.get_untracked().is_none() {
            let mut a = self.anchor_x.get_untracked();
            let moved = settle(&g.x, g.cx, ratio, &mut a, self.scroll_x.get_untracked());
            self.anchor_x.set(a);
            if let Some(x) = moved {
                self.scroll_x.set(x);
                self.hscroll.scroll_to(Point { x, y: Points::ZERO }, false);
            }
        }
    }

    // Presses.

    /// What a press at `position` in the scrolled content is on.
    fn target_at(&self, position: Point<Points>) -> Hit {
        let g = untracked(|| self.geo());
        let vx = (position.x - self.scroll_x.get_untracked()).0 as f64;
        let vy = (position.y - self.scroll_y.get_untracked()).0 as f64;
        let row = {
            let at = ((g.cy + vy) / g.row_height as f64).floor();
            (at >= 0.0 && (at as usize) < self.row_count()).then_some(at as usize)
        };
        if vx < g.lead as f64 {
            return Hit {
                row,
                column: None,
                header: true,
            };
        }
        let column = {
            let st = self.st.borrow();
            st.columns
                .display_at(vx - g.lead as f64, g.cx, g.columns_view())
                .map(|d| st.columns.def(d))
        };
        Hit {
            row,
            column,
            header: false,
        }
    }

    /// The anchor and active cell of a drag, preserving them on Shift.
    pub(super) fn drag_range(
        &self,
        hit: DataTableCellPosition,
        extend: bool,
    ) -> DataTableCellRange {
        if extend {
            match self.st.borrow().selection {
                Selection::Range(range) => return DataTableCellRange { end: hit, ..range },
                Selection::Cell(row, col) => {
                    return DataTableCellRange::new(
                        DataTableCellPosition::new(row as u32, col as u32),
                        hit,
                    );
                }
                _ => {}
            }
        }
        DataTableCellRange::new(hit, hit)
    }

    pub(super) fn select_drag_range(&self, range: DataTableCellRange) {
        let rows = self.row_count();
        let columns = self.st.borrow().defs.len();
        if !selection::range_in_bounds(range, rows, columns) {
            return;
        }
        let cleared = self.st.borrow_mut().active.take().is_some();
        if cleared {
            self.bump_data();
        }
        self.set_selection(Selection::Range(range), true);
    }

    pub(super) fn range_columns(&self, range: DataTableCellRange) -> Option<Range<usize>> {
        self.layout_rev.get();
        let st = self.st.borrow();
        let first = st.columns.display_of(range.start.column as usize)?;
        let last = st.columns.display_of(range.end.column as usize)?;
        Some(first.min(last)..last.max(first) + 1)
    }

    pub(crate) fn drag_cell_at(&self, position: Point<Points>) -> Option<DataTableCellPosition> {
        let hit = self.target_at(position);
        let row = hit.row?;
        let column = hit.column?;
        (!hit.header && self.selectable(column))
            .then_some(DataTableCellPosition::new(row as u32, column as u32))
    }

    /// Viewport-relative pointer coordinates from a `hit_view` content point.
    pub(crate) fn drag_viewport_point(&self, position: Point<Points>) -> Point<Points> {
        Point {
            x: position.x - self.scroll_x.get_untracked(),
            y: position.y - self.scroll_y.get_untracked(),
        }
    }

    /// Resolves the cell under the pointer after clamping it to the body.
    /// A column that cannot be selected leaves the drag's end where it was.
    pub(crate) fn drag_cell_at_viewport(
        &self,
        viewport: Point<Points>,
    ) -> Option<DataTableCellPosition> {
        let g = untracked(|| self.geo());
        self.drag_cell_at_offsets(viewport, &g, g.cx, g.cy)
    }

    fn drag_cell_at_offsets(
        &self,
        viewport: Point<Points>,
        g: &Geo,
        cx: f64,
        cy: f64,
    ) -> Option<DataTableCellPosition> {
        let row_count = self.row_count();
        if row_count == 0 {
            return None;
        }
        let raw_row = ((cy + viewport.y.0 as f64) / g.row_height as f64).floor();
        let row = (raw_row.max(0.0) as usize).min(row_count - 1);
        let col_view = g.columns_view();
        let col_x = (viewport.x.0 as f64 - g.lead as f64).clamp(0.0, (col_view - 0.5).max(0.0));
        let column = {
            let st = self.st.borrow();
            let display = st
                .columns
                .display_at(col_x, cx, col_view)
                .or_else(|| st.columns.len().checked_sub(1))?;
            st.columns.def(display)
        };
        self.selectable(column)
            .then_some(DataTableCellPosition::new(row as u32, column as u32))
    }

    /// Whether a viewport-relative pointer is outside the scroll area and should auto-scroll.
    pub(crate) fn drag_needs_auto_scroll(&self, viewport: Point<Points>) -> bool {
        let g = untracked(|| self.geo());
        let vx = viewport.x.0 as f64;
        let vy = viewport.y.0 as f64;
        let lead = g.lead as f64;
        let right = lead + g.columns_view();
        let bottom = g.y.viewport;
        vx < lead || vx > right - 8.0 || vy < 0.0 || vy > bottom - 8.0
    }

    /// Advances scroll by one frame while dragging past an edge and returns the new target cell.
    pub(crate) fn drag_auto_scroll(
        &self,
        viewport: Point<Points>,
    ) -> Option<DataTableCellPosition> {
        let g = untracked(|| self.geo());
        let vx = viewport.x.0 as f64;
        let vy = viewport.y.0 as f64;
        let lead = g.lead as f64;
        let right = lead + g.columns_view();
        let bottom = g.y.viewport;

        let dx = if vx < lead {
            -((lead - vx) * 0.45).clamp(6.0, 36.0)
        } else if vx > right - 8.0 {
            ((vx - (right - 8.0)) * 0.45).clamp(6.0, 36.0)
        } else {
            0.0
        };
        let dy = if vy < 0.0 {
            -((-vy) * 0.45).clamp(6.0, 36.0)
        } else if vy > bottom - 8.0 {
            ((vy - (bottom - 8.0)) * 0.45).clamp(6.0, 36.0)
        } else {
            0.0
        };
        if dx == 0.0 && dy == 0.0 {
            return None;
        }

        let next_cx = auto_scroll_offset(&g.x, g.cx, dx);
        let next_cy = auto_scroll_offset(&g.y, g.cy, dy);
        let moved_x = (next_cx - g.cx).abs() > 0.5;
        let moved_y = (next_cy - g.cy).abs() > 0.5;
        if !moved_x && !moved_y {
            return None;
        }
        if moved_x {
            self.scroll_columns_to(&g, next_cx, false);
        }
        if moved_y {
            self.scroll_rows_to(&g, next_cy, false);
        }
        self.drag_cell_at_offsets(viewport, &g, next_cx, next_cy)
    }

    /// A press (or tap) of the body, at `press.position` in the hit layer's
    /// content. On a cell `renderCell` draws, a view of the app's there
    /// that hears presses takes it (the body under the hit layer takes no
    /// pointer); else it presses the row or cell.
    pub(crate) fn press_with(&self, press: &PressEvent) {
        let hit = self.target_at(press.position);
        // Counted before a cell of the app's takes it, so a press there
        // breaks a streak on another target too.
        let (clicks, modifiers) = (self.clicks_on(hit, press.clicks), press.modifiers);
        let cell = match (hit.row, hit.column) {
            (Some(row), Some(def)) if !hit.header => self.custom_cells.borrow().showing(row, def),
            _ => None,
        };
        let Some((_, cell)) = cell else {
            self.press_hit(hit, clicks, modifiers);
            return;
        };
        let taken = cell.press_at(*press);
        let dt = self.clone();
        spawn(async move {
            if !taken.await {
                dt.press_hit(hit, clicks, modifiers);
            }
        });
    }

    /// A press of a made row, the views that show the cells (a platform's
    /// pointer reaches the hit layer instead, as headless tests' presses
    /// do; assistive technologies press what they see). `x` is in the row, whose left is where
    /// the region's cells start from: for the scrolling columns, the first
    /// of the chunk they are placed from (`origin`).
    pub(crate) fn press_row_with(
        &self,
        row: usize,
        region: PressRegion,
        x: Points,
        clicks: u32,
        modifiers: Modifiers,
    ) {
        let hit = self.row_hit(row, region, x);
        self.press_hit(hit, self.clicks_on(hit, clicks), modifiers);
    }

    /// A context menu asked for at `x` in row `row`'s `region`, at `page`
    /// in the root (as [`Dt::press_row_with`]).
    pub(crate) fn row_context_menu(
        &self,
        row: usize,
        region: PressRegion,
        x: Points,
        page: Point<Points>,
    ) {
        let hit = self.row_hit(row, region, x);
        self.open_context_menu(hit, page);
    }

    /// A context menu asked for at column `def`'s title, at `page` in the
    /// root.
    pub(crate) fn header_context_menu(&self, def: usize, page: Point<Points>) {
        let hit = Hit {
            row: None,
            column: Some(def),
            header: false,
        };
        self.open_context_menu(hit, page);
    }

    /// What is at `x` in row `row`'s `region`.
    fn row_hit(&self, row: usize, region: PressRegion, x: Points) -> Hit {
        let column = {
            let st = self.st.borrow();
            let at = match region {
                PressRegion::Lead => None,
                PressRegion::Fixed => st.columns.display_at_table(x.0 as f64),
                PressRegion::End => st
                    .columns
                    .display_at_table(st.columns.start(st.columns.end_start()) + x.0 as f64),
                PressRegion::Scroll { origin } => st
                    .columns
                    .display_at_table(st.columns.start(origin.min(st.columns.len())) + x.0 as f64),
            };
            at.map(|d| st.columns.def(d))
        };
        Hit {
            row: Some(row).filter(|&r| r < self.row_count()),
            column,
            header: region == PressRegion::Lead,
        }
    }

    /// Whether a press with `modifiers` held selects (`selectOnModifierPress`):
    /// a row, a cell or a title.
    fn selects_on(&self, modifiers: Modifiers) -> bool {
        self.props.select_on_modifier_press.get_untracked()
            || !(secondary_modifier(modifiers) || modifiers.shift)
    }

    /// What a press selects, as gpui-component's table: a cell when cells
    /// select (the selected cell again, without a row header, its row); a
    /// row when rows select, of a press of its row header or of a row whose
    /// cells do not select. Shift or the secondary modifier selects only
    /// when `selectOnModifierPress`; the press is reported either way.
    fn press_hit(&self, hit: Hit, clicks: u32, modifiers: Modifiers) {
        self.take_focus();
        let cleared_active = self.st.borrow_mut().active.take().is_some();
        let Some(row) = hit.row else {
            if cleared_active {
                self.bump_data();
            }
            return;
        };
        let allowed = untracked(|| self.selectable_kinds());
        let double = clicks == 2;
        let cell = hit.column.filter(|_| !hit.header && allowed.cells);
        let next = match cell {
            // A cell of a column that does not select: nothing.
            Some(c) if !self.selectable(c) => None,
            // Shift or the secondary modifier, left for the app.
            Some(_) if !self.selects_on(modifiers) => None,
            Some(column)
                if modifiers.shift
                    && !secondary_modifier(modifiers)
                    && self.props.cell_range_selectable.get_untracked() =>
            {
                let position = DataTableCellPosition::new(row as u32, column as u32);
                Some(Selection::Range(self.drag_range(position, true)))
            }
            Some(c) => {
                let again = self.st.borrow().selection == Selection::Cell(row, c);
                let escalate = !untracked(|| self.row_header_shown())
                    && allowed.rows
                    && again
                    && !double
                    && self.selects_on(modifiers);
                Some(if escalate {
                    Selection::Row(row)
                } else {
                    Selection::Cell(row, c)
                })
            }
            None if allowed.rows && self.selects_on(modifiers) => Some(Selection::Row(row)),
            None => None,
        };
        if let Some(next) = next {
            self.set_selection(next, true);
            if cleared_active {
                self.bump_data();
            }
        } else if cleared_active {
            self.bump_data();
        }
        self.cx.emit(DataTableEvent::RowPress(DataTablePress {
            row: row as u32,
            column: hit.column.filter(|_| !hit.header).map(|c| c as u32),
            clicks,
            shift: modifiers.shift,
            control: modifiers.ctrl,
            alt: modifiers.alt,
            platform: modifiers.cmd,
        }));
        if double {
            self.cx.emit(DataTableEvent::DoublePress(DataTableTarget {
                row: Some(row as u32),
                column: hit.column.filter(|_| !hit.header).map(|c| c as u32),
            }));
        }
    }

    /// The clicks of a press of `hit` that the platform counted `clicks`:
    /// a streak counts only presses of the same target (as native tables'
    /// double click), so a quick press of another row, cell or title is a
    /// first press.
    fn clicks_on(&self, hit: Hit, clicks: u32) -> u32 {
        if clicks == 0 {
            // Not from a pointer (assistive technologies): no streak.
            return 0;
        }
        let counted = streak_clicks(self.last_press.get(), hit, clicks);
        self.last_press.set(Some((hit, counted)));
        counted
    }

    /// The context menu's mark (the ref's `menuTarget`).
    pub(crate) fn menu_target(&self) -> Option<DataTableTarget> {
        self.st
            .borrow()
            .active
            .map(|(row, column)| DataTableTarget {
                row: row.map(|r| r as u32),
                column: column.map(|c| c as u32),
            })
    }

    /// Drops the context menu's mark.
    pub(crate) fn clear_menu_target(&self) {
        if self.st.borrow_mut().active.take().is_some() {
            self.bump_data();
        }
    }

    /// A context menu asked for at `position`.
    pub(crate) fn context_menu(&self, position: Point<Points>, page: Point<Points>) {
        let hit = self.target_at(position);
        self.open_context_menu(hit, page);
    }

    /// Marks what `hit` names as the menu's and tells the app
    /// (`onContextMenu`).
    fn open_context_menu(&self, hit: Hit, page: Point<Points>) {
        self.take_focus();
        let column = hit.column.filter(|_| !hit.header);
        // Where rows select and cells do not, the row is the menu's, as
        // gpui-component marks it.
        let cells = untracked(|| self.selectable_kinds()).cells;
        let mark = if hit.row.is_some() && !cells {
            None
        } else {
            column
        };
        self.st.borrow_mut().active = Some((hit.row, mark));
        self.bump_data();
        self.cx
            .emit(DataTableEvent::ContextMenu(DataTableContextMenu {
                row: hit.row.map(|r| r as u32),
                column: column.map(|c| c as u32),
                x: page.x,
                y: page.y,
            }));
    }

    /// The pointer moved over the body (`mouse.position` in the hit
    /// layer's content): it hovers the row, and inside a cell
    /// `renderCell` draws the app's views under it (the body under the hit
    /// layer takes no pointer).
    pub(crate) fn hover_at(&self, mouse: &MouseEvent) {
        let hit = self.target_at(mouse.position);
        if self.hover.get_untracked() != hit.row {
            self.hover.set(hit.row);
        }
        let cell = match (hit.row, hit.column) {
            (Some(row), Some(def)) if !hit.header => self.custom_cells.borrow().showing(row, def),
            _ => None,
        };
        let before = self.hovered_cell.replace(cell);
        if let Some((key, view)) = before
            && cell.is_none_or(|(k, _)| k != key)
        {
            drop(view.hover_at(None));
        }
        match cell {
            Some((key, view)) => {
                let cursor = view.hover_at(Some(*mouse));
                let dt = self.clone();
                spawn(async move {
                    let cursor = cursor.await;
                    // Only while the pointer is still over that cell.
                    if dt.hovered_cell.get().is_some_and(|(k, _)| k == key)
                        && dt.cell_cursor.get_untracked() != cursor
                    {
                        dt.cell_cursor.set(cursor);
                    }
                });
            }
            None => self.set_cell_cursor(Cursor::Auto),
        }
    }

    fn set_cell_cursor(&self, cursor: Cursor) {
        if self.cell_cursor.get_untracked() != cursor {
            self.cell_cursor.set(cursor);
        }
    }

    /// The pointer left the body.
    pub(crate) fn hover_left(&self) {
        if self.hover.get_untracked().is_some() {
            self.hover.set(None);
        }
        self.set_cell_cursor(Cursor::Auto);
        if let Some((_, view)) = self.hovered_cell.take() {
            drop(view.hover_at(None));
        }
    }

    /// A title was pressed: it selects its column when columns select and
    /// the column does, and the press carries no modifier the app kept
    /// (`selectOnModifierPress`). Sorting is the sort button's. The press
    /// is reported either way (`onColumnPress`).
    pub(crate) fn header_press(&self, def: usize, clicks: u32, modifiers: Modifiers) {
        let title = Hit {
            row: None,
            column: Some(def),
            header: true,
        };
        let clicks = self.clicks_on(title, clicks);
        self.take_focus();
        if self.props.column_selectable.get_untracked()
            && self.selectable(def)
            && self.selects_on(modifiers)
        {
            self.set_selection(Selection::Column(def), true);
        }
        self.cx
            .emit(DataTableEvent::ColumnPress(DataTableColumnPress {
                column: def as u32,
                clicks,
                shift: modifiers.shift,
                control: modifiers.ctrl,
                alt: modifiers.alt,
                platform: modifiers.cmd,
            }));
        if clicks == 2 {
            self.cx.emit(DataTableEvent::DoublePress(DataTableTarget {
                row: None,
                column: Some(def as u32),
            }));
        }
    }

    /// The sort indicator was pressed: the next sort.
    pub(crate) fn sort_next(&self, def: usize) {
        let key = {
            let st = self.st.borrow();
            match st.defs.get(def) {
                Some(c) => c.key.clone(),
                None => return,
            }
        };
        let current = self.props.sort.get_untracked();
        let next = match current {
            Some(s) if s.key == key => match s.direction {
                DataTableSortDirection::Ascending => Some(DataTableSort {
                    key,
                    direction: DataTableSortDirection::Descending,
                }),
                DataTableSortDirection::Descending => None,
            },
            _ => Some(DataTableSort {
                key,
                direction: DataTableSortDirection::Ascending,
            }),
        };
        self.cx.emit(DataTableEvent::SortChange(next));
    }

    // Columns.

    pub(crate) fn resizable(&self, def: usize) -> bool {
        let table = self.props.resizable_columns.get();
        self.st
            .borrow()
            .defs
            .get(def)
            .is_some_and(|c| c.resizable.unwrap_or(table))
    }

    pub(crate) fn movable(&self, def: usize) -> bool {
        let table = self.props.movable_columns.get();
        self.st
            .borrow()
            .defs
            .get(def)
            .is_some_and(|c| c.movable.unwrap_or(table))
    }

    pub(crate) fn resize_start(&self, def: usize) {
        let width = {
            let st = self.st.borrow();
            if st.columns.display_of(def).is_none() {
                return;
            }
            st.columns.width(def)
        };
        *self.resizing.borrow_mut() = Some((def, width));
    }

    pub(crate) fn resize_move(&self, offset: Points) {
        let Some((def, from)) = *self.resizing.borrow() else {
            return;
        };
        if self.st.borrow().columns.display_of(def).is_none() {
            self.resizing.borrow_mut().take();
            return;
        }
        self.set_width(def, from + offset.0, true);
        // As gpui-component's: the edge being dragged stays in view, the
        // table scrolling as it passes the viewport's end.
        self.reveal_trailing_edge(def);
    }

    fn reveal_trailing_edge(&self, def: usize) {
        let g = untracked(|| self.geo());
        let end = {
            let st = self.st.borrow();
            let Some(display) = st.columns.display_of(def) else {
                return;
            };
            if st.columns.is_fixed(display) {
                return;
            }
            st.columns.start(display) - st.columns.fixed_width()
                + st.columns.display_width(display) as f64
        };
        if end <= g.cx + g.x.viewport {
            return;
        }
        let to = g.x.reveal(g.cx, end - 1.0, end);
        if to != g.cx {
            self.scroll_columns_to(&g, to, false);
        }
    }

    /// The drag ended at `offset`. A press that did not move the handle,
    /// twice in a row, fits the column.
    pub(crate) fn resize_end(&self, offset: Points) {
        let Some((def, _)) = self.resizing.borrow_mut().take() else {
            return;
        };
        if offset.0.abs() > MOVE_SLOP || self.st.borrow().columns.display_of(def).is_none() {
            *self.handle_tap.borrow_mut() = None;
            return;
        }
        let now = nsh_core::time::now();
        let previous = self.handle_tap.borrow_mut().take();
        match previous {
            Some((last, at)) if last == def && now.duration_since(at) < DOUBLE_PRESS => {
                self.fit(def);
            }
            _ => *self.handle_tap.borrow_mut() = Some((def, now)),
        }
    }

    /// Sets column `def`'s width; tells the app when it changed.
    fn set_width(&self, def: usize, width: f32, report: bool) -> Option<f32> {
        let (changed, now, key) = {
            let mut st = self.st.borrow_mut();
            if def >= st.defs.len() {
                return None;
            }
            let changed = st.columns.set_width(def, width);
            (changed, st.columns.width(def), st.defs[def].key.clone())
        };
        if changed {
            self.bump_layout();
            if report {
                self.cx.emit(DataTableEvent::ColumnResize(key, Points(now)));
            }
        }
        Some(now)
    }

    pub(crate) fn set_column_width(&self, key: &str, width: Points, report: bool) {
        let def = self.st.borrow().defs.iter().position(|c| c.key == key);
        match def {
            Some(def) => {
                self.set_width(def, width.0, report);
            }
            None => log::warn!("DataTable.setColumnWidth: no column `{key}`"),
        }
    }

    pub(crate) fn column_widths(&self) -> Vec<Points> {
        self.st
            .borrow()
            .columns
            .widths()
            .iter()
            .map(|&w| Points(w))
            .collect()
    }

    /// Fits the column `key` to its widest text and title; a `TypeError`
    /// for a key no column has.
    pub(crate) fn fit_column(&self, key: &str) -> Result<Points, JsError> {
        let no_column = || JsError::Type(format!("DataTable.fitColumn: no column `{key}`"));
        let def = self
            .st
            .borrow()
            .defs
            .iter()
            .position(|c| c.key == key)
            .ok_or_else(no_column)?;
        self.fit(def).map(Points).ok_or_else(no_column)
    }

    /// Fits column `def` to its content (the user's double press, or the
    /// app's `fitColumn`): it keeps that width, reported as a resize.
    pub(crate) fn fit(&self, def: usize) -> Option<f32> {
        let rows = self.fit_rows(&untracked(|| self.visible_rows()));
        let width = self.measure(def, rows, false)?;
        self.set_width(def, width, true)
    }

    /// The rows in view and up to `FIT_ROWS` around them that are held.
    fn fit_rows(&self, visible: &Range<usize>) -> Range<usize> {
        let rows = self.row_count();
        let start = self.props.data_start.get_untracked() as usize;
        let end = start.saturating_add(self.props.data.with_untracked(|d| d.len()));
        let from = visible.start.saturating_sub(FIT_ROWS).max(start);
        let to = visible.end.saturating_add(FIT_ROWS).min(rows).min(end);
        from..to.max(from)
    }

    /// An explicit fit can use the title alone. Auto-fit waits for a nonempty cell.
    fn measure(&self, def: usize, rows: Range<usize>, auto: bool) -> Option<f32> {
        let mut css = None;
        let mut widest = 0.0_f32;
        let mut text = String::new();
        let mut flat = String::new();
        for row in rows {
            text.clear();
            self.write_cell(row, def, &mut text);
            if !text.is_empty() {
                let measured = if text.contains(TextLineBreak::is_mandatory) {
                    flat.clear();
                    flatten_line_breaks(&text, &mut flat);
                    flat.as_str()
                } else {
                    text.as_str()
                };
                let font = css.get_or_insert_with(|| self.font_css());
                widest = widest.max(measure_text(font, measured).0);
            }
        }
        if auto && css.is_none() {
            return None;
        }
        let css = css.unwrap_or_else(|| self.font_css());
        let mut title = measure_text(&css, &self.title(def)).0;
        let st = self.st.borrow();
        let column = st.defs.get(def)?;
        if column.sortable {
            title += SORT_WIDTH;
        }
        let padding = column.fit_padding.map_or(0.0, |p| p.0.max(0.0));
        Some((widest.max(title) + padding).ceil())
    }

    /// A title was grabbed to move its column.
    pub(crate) fn move_start(&self, display: usize) {
        if display >= self.st.borrow().columns.len() {
            return;
        }
        self.column_drag.set(Some(MoveDrag {
            from: display,
            to: display,
            moving: false,
        }));
    }

    /// The drag is at `x`, in the table's viewport: where it would drop.
    pub(crate) fn move_to(&self, x: f32, travelled: f32) {
        let Some(drag) = self.column_drag.get_untracked() else {
            return;
        };
        let g = untracked(|| self.geo());
        let to = {
            let st = self.st.borrow();
            if drag.from >= st.columns.len() {
                drop(st);
                self.column_drag.set(None);
                return;
            }
            let table_x = (x - g.lead) as f64;
            let at = st
                .columns
                .display_at(table_x.max(0.0), g.cx, g.columns_view());
            // Within the zone the column is in.
            let zone = st.columns.zone_of(drag.from);
            let (low, high) = (zone.start, zone.end.saturating_sub(1).max(zone.start));
            at.unwrap_or(if table_x < 0.0 { low } else { high })
                .clamp(low, high)
        };
        let next = MoveDrag {
            from: drag.from,
            to,
            moving: drag.moving || travelled.abs() > MOVE_SLOP,
        };
        if next != drag {
            self.column_drag.set(Some(next));
        }
    }

    pub(crate) fn move_end(&self, drop: bool) {
        let Some(drag) = self.column_drag.get_untracked() else {
            return;
        };
        self.column_drag.set(None);
        if !drop || !drag.moving || drag.from == drag.to {
            return;
        }
        let event = {
            let mut st = self.st.borrow_mut();
            if drag.from >= st.columns.len() || drag.to >= st.columns.len() {
                return;
            }
            let def = st.columns.def(drag.from);
            let Some(column) = st.defs.get(def) else {
                return;
            };
            let key = column.key.clone();
            if !st.columns.move_to(drag.from, drag.to) {
                return;
            }
            let order = st
                .columns
                .all()
                .iter()
                .map(|&d| st.defs[d].key.clone())
                .collect();
            super::DataTableColumnMove {
                key,
                from: drag.from as u32,
                to: drag.to as u32,
                order,
            }
        };
        self.bump_layout();
        self.cx.emit(DataTableEvent::ColumnMove(event));
    }

    // Text out.

    /// The titles and the texts of rows `start..end` (default all given).
    pub(crate) fn dump(&self, start: Option<usize>, end: Option<usize>) -> DataTableDump {
        let first = self.props.data_start.get_untracked() as usize;
        let given = first + self.props.data.with_untracked(|d| d.len());
        let rows = self.row_count();
        let from = start.unwrap_or(first).max(first);
        let to = end.unwrap_or(given).min(given).min(rows);
        let order: Vec<usize> = self.st.borrow().columns.order().to_vec();
        let headers = order.iter().map(|&d| self.title(d).to_string()).collect();
        let rows = (from..to.max(from))
            .map(|row| {
                order
                    .iter()
                    .map(|&d| {
                        let mut text = String::new();
                        self.write_cell(row, d, &mut text);
                        text
                    })
                    .collect()
            })
            .collect();
        DataTableDump { headers, rows }
    }

    /// The rectangle's fields in display order, including rows outside the viewport.
    fn range_text(&self, range: DataTableCellRange) -> Option<String> {
        if range.start == range.end {
            let mut text = String::new();
            self.write_cell(
                range.start.row as usize,
                range.start.column as usize,
                &mut text,
            );
            return Some(text);
        }
        let columns = untracked(|| self.range_columns(range))?;
        let start = self.props.data_start.get_untracked();
        let st = self.st.borrow();
        let columns = &st.columns.order()[columns];
        let mut text = String::new();
        self.props.data.with_untracked(|data| {
            for (i, row) in range.rows().take(COPY_ROWS).enumerate() {
                if i > 0 {
                    text.push('\n');
                }
                let at = row.checked_sub(start);
                for (j, &def) in columns.iter().enumerate() {
                    if j > 0 {
                        text.push('\t');
                    }
                    if let Some(at) = at {
                        data.cell(at as usize, &st.defs[def].key, def)
                            .write_tsv(&mut text);
                    }
                }
            }
        });
        Some(text)
    }

    /// The text of the selection, with tabs between columns and line breaks between rows.
    pub(crate) fn selection_text(&self) -> Option<String> {
        let st = self.st.borrow();
        let (rows, columns) = match &st.selection {
            Selection::None => return None,
            Selection::Range(range) => return self.range_text(*range),
            Selection::Cell(row, def) => (*row..*row + 1, std::slice::from_ref(def)),
            Selection::Row(row) => (*row..*row + 1, st.columns.order()),
            Selection::Column(def) => (
                0..self.row_count().min(COPY_ROWS),
                std::slice::from_ref(def),
            ),
        };
        let start = self.props.data_start.get_untracked() as usize;
        let mut text = String::new();
        self.props.data.with_untracked(|data| {
            for (i, row) in rows.enumerate() {
                if i > 0 {
                    text.push('\n');
                }
                let at = row.checked_sub(start).filter(|&at| at < data.len());
                for (j, &def) in columns.iter().enumerate() {
                    if j > 0 {
                        text.push('\t');
                    }
                    if let Some(at) = at
                        && let Some(column) = st.defs.get(def)
                    {
                        data.cell(at, &column.key, def).write_to(&mut text);
                    }
                }
            }
        });
        Some(text)
    }

    pub(crate) fn copy_selection(&self) {
        if let Some(text) = self.selection_text() {
            drop(set_clipboard_text(text));
        }
    }
}

/// The region of the body a made row is in (`Dt::press_row`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PressRegion {
    Lead,
    Fixed,
    /// The columns fixed at the end.
    End,
    /// The scrolling columns, placed from the column at display index
    /// `origin`.
    Scroll {
        origin: usize,
    },
}

/// The clicks of a press of `hit` the platform counted `clicks` (one or
/// more), after the last press `last` (its target and counted clicks): a
/// press of the same target goes on the streak, another starts over.
fn streak_clicks(last: Option<(Hit, u32)>, hit: Hit, clicks: u32) -> u32 {
    match last {
        Some((last, n)) if clicks > 1 && last == hit => (n + 1).min(clicks),
        _ => 1,
    }
}

/// What a press landed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hit {
    row: Option<usize>,
    /// The column's definition index.
    column: Option<usize>,
    /// The row header.
    header: bool,
}

fn range_of(range: &Range<usize>) -> DataTableRange {
    DataTableRange {
        start: range.start as u32,
        end: range.end as u32,
    }
}

fn to_public(selection: Selection) -> Option<DataTableSelection> {
    (selection != Selection::None).then(|| DataTableSelection {
        row: selection.row().map(|row| row as u32),
        column: selection.column().map(|column| column as u32),
        range: match selection {
            Selection::Range(range) => Some(range),
            _ => None,
        },
    })
}

fn from_public(selection: DataTableSelection) -> Selection {
    if let Some(range) = selection.range {
        return Selection::Range(range);
    }
    match (selection.row, selection.column) {
        (Some(r), Some(c)) => Selection::Cell(r as usize, c as usize),
        (Some(r), None) => Selection::Row(r as usize),
        (None, Some(c)) => Selection::Column(c as usize),
        (None, None) => Selection::None,
    }
}

/// The content offset an auto-scroll step of `delta` from `at` reaches.
/// The offsets are the content's, not the scroll view's: a scaled axis
/// reaches its content's end, past [`super::axis::MAX_EXTENT`].
fn auto_scroll_offset(axis: &Axis, at: f64, delta: f64) -> f64 {
    (at + delta).clamp(0.0, (axis.total - axis.viewport).max(0.0))
}

/// The `cellClasses` of each cell, the first with a class for a cell.
fn index_cell_classes(list: &[DataTableCellClass]) -> FxHashMap<(u32, u32), SharedString> {
    let mut map = FxHashMap::default();
    for c in list.iter().filter(|c| !c.class.is_empty()) {
        map.entry((c.row, c.column))
            .or_insert_with(|| c.class.clone());
    }
    map
}

/// A scroll came to rest on `axis` at scroll offset `scroll`, showing
/// content offset `content`: `anchor` is retargeted by [`Axis::anchor_at`],
/// proportional in the interior with native room reserved near either end.
/// The scroll offset the scroll view moves to, unseen, is returned when it
/// is not already there.
///
/// The anchor moves even when the scroll view does not. A drag back
/// to the top ends at offset 0, already where the bar stands for the top;
/// keeping the anchor that stood for the content before that drag makes the
/// next one, followed from it, jump back toward that content.
fn settle(
    axis: &Axis,
    content: f64,
    pixel_ratio: f64,
    anchor: &mut Anchor,
    scroll: Points,
) -> Option<Points> {
    *anchor = axis.anchor_at(content, pixel_ratio);
    let to = Points(anchor.scroll as f32);
    (to != scroll).then_some(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #5858: the platform counts presses in a row wherever they land; a
    /// quick press of another row (or cell, or title) is a first press.
    #[test]
    fn a_click_streak_counts_presses_of_one_target() {
        let at = |row, column| Hit {
            row,
            column,
            header: false,
        };
        let (r3, r4) = (at(Some(3), Some(0)), at(Some(4), Some(0)));
        let first = streak_clicks(None, r3, 1);
        assert_eq!(first, 1);
        assert_eq!(streak_clicks(Some((r3, first)), r4, 2), 1);
        assert_eq!(streak_clicks(Some((r3, first)), at(Some(3), Some(1)), 2), 1);
        assert_eq!(streak_clicks(Some((r3, first)), r3, 2), 2);
        assert_eq!(streak_clicks(Some((r3, 2)), r3, 3), 3);
        // Row 3, row 4, row 4: the third press is row 4's second.
        assert_eq!(streak_clicks(Some((r4, 1)), r4, 3), 2);
        // A title and the row header of no row differ.
        let title = Hit {
            row: None,
            column: Some(0),
            header: true,
        };
        assert_eq!(streak_clicks(Some((title, 1)), at(None, Some(0)), 2), 1);
    }

    #[test]
    fn selections_convert_both_ways() {
        for s in [
            Selection::None,
            Selection::Row(3),
            Selection::Column(2),
            Selection::Cell(4, 1),
        ] {
            assert_eq!(from_public(to_public(s).unwrap_or_default()), s);
        }
    }

    #[test]
    fn a_column_without_limits_gets_the_defaults() {
        let spec = spec_of(&DataTableColumn::default());
        assert_eq!((spec.width, spec.min, spec.max), (120.0, 20.0, 1200.0));
        let column = DataTableColumn {
            min_width: Some(Points(300.0)),
            max_width: Some(Points(100.0)),
            ..Default::default()
        };
        let spec = spec_of(&column);
        assert!(spec.max >= spec.min);
    }

    #[test]
    fn a_column_width_that_is_not_a_number_is_the_default() {
        let column = DataTableColumn {
            width: Some(Points(f32::NAN)),
            ..Default::default()
        };
        assert_eq!(spec_of(&column).width, DEFAULT_WIDTH);
        let columns = Columns::new(vec![spec_of(&column)]);
        assert!(columns.total().is_finite());
    }

    #[test]
    fn auto_scroll_reaches_the_end_of_scaled_content() {
        // A million rows of 28 points: the content is far longer than the
        // scroll view's extent, and a drag past the bottom still reaches it.
        let axis = Axis::new(28_000_000.0, 600.0);
        assert!(axis.scaled());
        let end = axis.total - axis.viewport;
        let near = end - 20.0;
        assert_eq!(auto_scroll_offset(&axis, near, 10.0), near + 10.0);
        assert_eq!(auto_scroll_offset(&axis, near, 36.0), end);
        assert_eq!(auto_scroll_offset(&axis, 10.0, -36.0), 0.0);
        let short = Axis::new(400.0, 600.0);
        assert_eq!(auto_scroll_offset(&short, 0.0, 36.0), 0.0);
    }

    #[test]
    fn the_first_class_of_a_cell_is_kept() {
        let class = |row, column, class: &'static str| DataTableCellClass {
            row,
            column,
            class: class.into(),
        };
        let map = index_cell_classes(&[
            class(1, 2, ""),
            class(1, 2, "up"),
            class(1, 2, "down"),
            class(3, 0, "flat"),
        ]);
        assert_eq!(map.len(), 2);
        assert_eq!(map[&(1, 2)], "up");
        assert_eq!(map[&(3, 0)], "flat");
    }

    #[test]
    fn a_rest_at_the_top_retargets_the_anchor_without_moving() {
        // A million rows of 28 points, dragged back to the top: the scroll
        // view is at 0 and shows the top, already where the bar stands, while
        // the anchor still stands for scaled content further down.
        let axis = Axis::new(28_000_000.0, 600.0);
        let mut anchor = axis.anchor_at(900_000.0, 2.0);
        assert!(axis.content_offset_from(58.0, anchor) > 500.0);
        let moved = settle(&axis, 0.0, 2.0, &mut anchor, Points::ZERO);
        assert_eq!(moved, None, "the scroll view stays at the top");
        // The next short drag is followed from the new anchor, one to one.
        let next = axis.content_offset_from(58.0, anchor);
        assert!((next - 58.0).abs() < 1e-6, "a drag of 58 shows {next}");
    }

    #[test]
    fn a_rest_away_from_the_bar_moves_the_scroll_view_there() {
        let axis = Axis::new(28_000_000.0, 600.0);
        let content = 14_000_000.0;
        let mut anchor = Anchor::default();
        let moved = settle(&axis, content, 2.0, &mut anchor, Points(10.0));
        assert_eq!(anchor, axis.anchor_at(content, 2.0));
        assert_eq!(moved, Some(Points(anchor.scroll as f32)));
        let at = Points(anchor.scroll as f32);
        let again = settle(&axis, content, 2.0, &mut anchor, at);
        assert_eq!(again, None, "once there, it stays");
    }

    #[test]
    fn single_line_flattens_line_breaks_without_touching_plain_text() {
        assert_eq!(single_line("plain text".into()), "plain text");
        for br in ['\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}'] {
            assert_eq!(single_line(format!("a{br}b").into()), "a b");
        }
        assert_eq!(single_line("a\r\n\u{2028}\u{85}b".into()), "a b");
        assert_eq!(single_line("a\tb\u{a0}c".into()), "a\tb\u{a0}c");
        assert_eq!(single_line("first\nsecond".into()), "first second");
        assert_eq!(single_line("first\r\nsecond".into()), "first second");
        assert_eq!(single_line("first\n\n\nsecond".into()), "first second");
        assert_eq!(single_line("first \n second".into()), "first second");
        assert_eq!(single_line("\n\nonly\r\n".into()), "only");
    }
}

/// Collapses mandatory line breaks in `text` into single spaces for one-line
/// display without allocating when `text` already fits on one line.
pub(crate) fn single_line(text: SharedString) -> SharedString {
    if !text.contains(TextLineBreak::is_mandatory) {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    flatten_line_breaks(&text, &mut out);
    out.into()
}

/// Appends `text` to `out` with line-break runs folded into single spaces.
pub(crate) fn flatten_line_breaks(text: &str, out: &mut String) {
    let mut broke = false;
    for ch in text.chars() {
        if TextLineBreak::is_mandatory(ch) {
            broke = !out.is_empty();
        } else {
            if broke {
                if !out.ends_with(' ') && ch != ' ' {
                    out.push(' ');
                } else if out.ends_with(' ') && ch == ' ' {
                    broke = false;
                    continue;
                }
                broke = false;
            }
            out.push(ch);
        }
    }
}

/// A wheel's delta in points, a line being `line_height`. Shift turns a
/// mouse's vertical notches horizontal, as scroll views take them on
/// Windows and Linux (AppKit already reports them horizontal).
pub(super) fn wheel_points(event: &nsh_core::WheelEvent, line_height: Points) -> Point<Points> {
    let delta = event.delta.points(line_height);
    if event.modifiers.shift && !event.delta.precise() && delta.x == Points::ZERO {
        Point {
            x: delta.y,
            y: Points::ZERO,
        }
    } else {
        delta
    }
}

#[cfg(test)]
mod wheel_tests {
    use nsh_core::{WheelDelta, WheelEvent, geometry::point, keymap::Modifiers};

    use super::*;

    fn wheel(delta: WheelDelta, shift: bool) -> WheelEvent {
        let at = point(Points::ZERO, Points::ZERO);
        WheelEvent::new(
            at,
            at,
            delta,
            Modifiers {
                shift,
                ..Modifiers::default()
            },
        )
    }

    #[test]
    fn shift_turns_mouse_notches_horizontal() {
        let line = px(20.0);
        let notch = WheelDelta::Lines(point(0.0, 3.0));
        assert_eq!(
            wheel_points(&wheel(notch, true), line),
            point(px(60.0), Points::ZERO)
        );
        assert_eq!(
            wheel_points(&wheel(notch, false), line),
            point(Points::ZERO, px(60.0))
        );
        // Precise and already horizontal deltas are left as they are.
        let precise = WheelDelta::Points(point(Points::ZERO, px(7.0)));
        assert_eq!(
            wheel_points(&wheel(precise, true), line),
            point(Points::ZERO, px(7.0))
        );
        let sideways = WheelDelta::Lines(point(2.0, 0.0));
        assert_eq!(
            wheel_points(&wheel(sideways, true), line),
            point(px(40.0), Points::ZERO)
        );
    }
}
