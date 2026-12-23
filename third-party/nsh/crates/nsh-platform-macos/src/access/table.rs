//! AppKit's table relationships, derived on demand from the mounted roles.
//! No indices or spans are declared by NSH: mounted rows and their cells
//! are in tree order, with unit spans. Nested tables have their own axes.

use std::cell::{Cell, RefCell};

use nsh_core::AccessibilityRole as Role;
use objc2::{
    DefinedClass, MainThreadOnly, Message, define_class, msg_send,
    rc::{Retained, Weak},
    runtime::{AnyObject, Sel},
    sel,
};
use objc2_app_kit::{NSAccessibility, NSAccessibilityColumnRole, NSAccessibilityElement, NSView};
use objc2_foundation::{NSArray, NSNotFound, NSRange, NSRect};
use rustc_hash::FxHashMap;

use super::{Reached, reached};
use crate::view::NshView;

struct TableIndex {
    rows: Vec<Weak<NSView>>,
    row_positions: FxHashMap<usize, usize>,
    row_cells: Vec<Vec<Weak<NSView>>>,
    cell_positions: FxHashMap<usize, (usize, usize)>,
    column_count: usize,
    column_headers: Vec<Vec<Weak<NSView>>>,
    all_headers: Vec<Weak<NSView>>,
    header_row: Option<usize>,
}

#[derive(Default)]
struct TableCache {
    epoch: u64,
    tables: FxHashMap<usize, TableIndex>,
}

thread_local! {
    /// Monotonic epoch bumped whenever any view state, tree link, or
    /// accessibility element visibility changes on the main thread.
    static TABLE_EPOCH: Cell<u64> = const { Cell::new(0) };
    /// Per-table structural snapshot built once per epoch so VoiceOver table
    /// queries stay $O(1)$ / $O(R)$ instead of $O(R^2 \cdot C^2)$.
    static TABLE_CACHE: RefCell<TableCache> = RefCell::default();
}

/// Invalidates cached accessibility table indices.
pub(crate) fn invalidate() {
    TABLE_EPOCH.with(|e| e.set(e.get().wrapping_add(1)));
}

fn ns_ptr(view: &NshView) -> usize {
    view.ns() as *const NSView as usize
}

fn upgrade(weak: &Weak<NSView>) -> Option<NshView> {
    weak.load().and_then(|v| NshView::from_ns(&v))
}

fn build_index(table: &NshView) -> (TableIndex, bool) {
    let mut complete = true;
    let raw_rows = descendants_checked(table, |r| r == Role::Row, &mut complete);
    let mut rows = Vec::with_capacity(raw_rows.len());
    let mut row_positions = FxHashMap::with_capacity_and_hasher(raw_rows.len(), Default::default());
    let mut row_cells = Vec::with_capacity(raw_rows.len());
    let mut cell_positions = FxHashMap::default();
    let mut column_count = 0usize;
    let mut column_headers: Vec<Vec<Weak<NSView>>> = Vec::new();
    let mut all_headers = Vec::new();
    let mut header_row = None;

    for (r_idx, row) in raw_rows.into_iter().enumerate() {
        row_positions.insert(ns_ptr(&row), r_idx);
        rows.push(Weak::new(row.ns()));
        let raw_cells = descendants_checked(
            &row,
            |r| matches!(r, Role::Cell | Role::ColumnHeader),
            &mut complete,
        );
        if raw_cells.len() > column_count {
            column_count = raw_cells.len();
            column_headers.resize_with(column_count, Vec::new);
        }
        let mut c_weaks = Vec::with_capacity(raw_cells.len());
        for (c_idx, cell) in raw_cells.into_iter().enumerate() {
            cell_positions.insert(ns_ptr(&cell), (r_idx, c_idx));
            let weak = Weak::new(cell.ns());
            if role(&cell) == Role::ColumnHeader {
                if header_row.is_none() {
                    header_row = Some(r_idx);
                }
                column_headers[c_idx].push(weak.clone());
                all_headers.push(weak.clone());
            }
            c_weaks.push(weak);
        }
        row_cells.push(c_weaks);
    }

    (
        TableIndex {
            rows,
            row_positions,
            row_cells,
            cell_positions,
            column_count,
            column_headers,
            all_headers,
            header_row,
        },
        complete,
    )
}

fn with_table_index<R>(table: &NshView, f: impl FnOnce(&TableIndex) -> R) -> Option<R> {
    if !is_table(role(table)) {
        return None;
    }
    let key = ns_ptr(table);
    let epoch = TABLE_EPOCH.with(Cell::get);
    let mut f = Some(f);
    let hit = TABLE_CACHE.with(|c| {
        let cache = c.borrow();
        if cache.epoch == epoch {
            cache
                .tables
                .get(&key)
                .map(|index| f.take().expect("closure called once")(index))
        } else {
            None
        }
    });
    if let Some(res) = hit {
        return Some(res);
    }
    let (index, complete) = build_index(table);
    let res = f.take().expect("closure called once")(&index);
    if complete {
        TABLE_CACHE.with(|c| {
            let mut cache = c.borrow_mut();
            if cache.epoch != epoch {
                cache.tables.clear();
                cache.epoch = epoch;
            }
            cache.tables.insert(key, index);
        });
    }
    Some(res)
}

fn role(view: &NshView) -> Role {
    view.try_state()
        .map_or(Role::None, |s| s.props().accessibility.role)
}

fn is_table(role: Role) -> bool {
    matches!(role, Role::Table | Role::Grid)
}

/// Only advertise table attributes on tables, and cell attributes on cells.
pub(crate) fn allows(view: &NshView, selector: Sel) -> Option<bool> {
    let role = role(view);
    if [
        sel!(accessibilityRows),
        sel!(accessibilityVisibleRows),
        sel!(accessibilitySelectedRows),
        sel!(accessibilityColumns),
        sel!(accessibilityVisibleColumns),
        sel!(accessibilityRowCount),
        sel!(accessibilityColumnCount),
        sel!(accessibilityCellForColumn:row:),
        sel!(accessibilityHeader),
    ]
    .contains(&selector)
    {
        Some(is_table(role))
    } else if selector == sel!(accessibilityVisibleCells) {
        Some(is_table(role) || role == Role::Row)
    } else if [
        sel!(accessibilityRowIndexRange),
        sel!(accessibilityColumnIndexRange),
    ]
    .contains(&selector)
    {
        Some(matches!(role, Role::Cell | Role::ColumnHeader))
    } else if selector == sel!(accessibilityColumnHeaderUIElements) {
        Some(is_table(role) || matches!(role, Role::Cell | Role::ColumnHeader))
    } else if selector == sel!(accessibilityIndex) {
        Some(role == Role::Row)
    } else {
        None
    }
}

/// Collects one axis through row groups and layout wrappers, stopping at
/// another structural element. Hidden and folded content stays hidden.
fn descendants_checked(
    view: &NshView,
    accepts: fn(Role) -> bool,
    complete: &mut bool,
) -> Vec<NshView> {
    fn gather(
        view: &NshView,
        accepts: fn(Role) -> bool,
        complete: &mut bool,
        out: &mut Vec<NshView>,
    ) {
        let Some(state) = view.try_state() else {
            *complete = false;
            return;
        };
        if reached(&state) != Reached::All {
            return;
        }
        drop(state);
        for child in view.child_views() {
            let Some(cs) = child.try_state() else {
                *complete = false;
                continue;
            };
            if cs.access().is_some_and(|a| a.ax.hidden) {
                continue;
            }
            let role = cs.props().accessibility.role;
            drop(cs);
            if accepts(role) && child.ns().isAccessibilityElement() {
                out.push(child);
            } else if !matches!(
                role,
                Role::Table | Role::Grid | Role::Row | Role::Cell | Role::ColumnHeader
            ) {
                gather(&child, accepts, complete, out);
            }
        }
    }
    let mut out = Vec::new();
    gather(view, accepts, complete, &mut out);
    out
}

fn descendants(view: &NshView, accepts: fn(Role) -> bool) -> Vec<NshView> {
    let mut ignored = true;
    descendants_checked(view, accepts, &mut ignored)
}

/// The exposed rows of a table, including header rows and offscreen rows.
pub(crate) fn rows(view: &NshView) -> Option<Vec<NshView>> {
    with_table_index(view, |idx| idx.rows.iter().filter_map(upgrade).collect())
}

fn cells(row: &NshView) -> Vec<NshView> {
    descendants(row, |r| matches!(r, Role::Cell | Role::ColumnHeader))
}

/// Views as the same accessibility objects AppKit reaches in the view tree.
pub(crate) fn array(views: &[NshView]) -> Retained<NSArray> {
    NSArray::from_slice(
        &views
            .iter()
            .map(|v| v.ns().as_ref())
            .collect::<Vec<&AnyObject>>(),
    )
}

fn ancestor(view: &NshView, accepts: fn(Role) -> bool) -> Option<NshView> {
    let mut at = view.parent_view();
    while let Some(view) = at {
        let role = role(&view);
        if accepts(role) {
            return Some(view);
        }
        if matches!(
            role,
            Role::Table | Role::Grid | Role::Row | Role::Cell | Role::ColumnHeader
        ) {
            return None;
        }
        at = view.parent_view();
    }
    None
}

/// The index of a row among its table's rows.
pub(crate) fn row_index(view: &NshView) -> Option<usize> {
    let table = ancestor(view, is_table)?;
    let ptr = ns_ptr(view);
    with_table_index(&table, |idx| idx.row_positions.get(&ptr).copied())?
}

/// A cell's zero-based row or column range, or an unknown range outside a table.
pub(crate) fn range(view: &NshView, column: bool) -> NSRange {
    let index = (|| {
        if !matches!(role(view), Role::Cell | Role::ColumnHeader) {
            return None;
        }
        let row = ancestor(view, |r| r == Role::Row)?;
        let table = ancestor(&row, is_table)?;
        let ptr = ns_ptr(view);
        let (r_idx, c_idx) =
            with_table_index(&table, |idx| idx.cell_positions.get(&ptr).copied())??;
        if column { Some(c_idx) } else { Some(r_idx) }
    })();
    index.map_or(NSRange::new(NSNotFound as usize, 0), |i| NSRange::new(i, 1))
}

/// The cell at a table coordinate. Negative and out-of-range indices have no cell.
pub(crate) fn cell(view: &NshView, column: isize, row: isize) -> Option<NshView> {
    let r = usize::try_from(row).ok()?;
    let c = usize::try_from(column).ok()?;
    with_table_index(view, |idx| idx.row_cells.get(r)?.get(c).and_then(upgrade))?
}

/// The table's column headers, or the headers of a cell's column.
pub(crate) fn headers(view: &NshView) -> Option<Vec<NshView>> {
    if matches!(role(view), Role::Cell | Role::ColumnHeader) {
        let row = ancestor(view, |r| r == Role::Row)?;
        let table = ancestor(&row, is_table)?;
        let ptr = ns_ptr(view);
        let cached = with_table_index(&table, |idx| {
            idx.cell_positions.get(&ptr).map(|&(_, col)| {
                idx.column_headers
                    .get(col)
                    .map(|hs| hs.iter().filter_map(upgrade).collect::<Vec<_>>())
                    .unwrap_or_default()
            })
        })?;
        if let Some(found) = cached {
            return Some(found);
        }
        let col = cells(&row).iter().position(|c| c.ns() == view.ns())?;
        return with_table_index(&table, |idx| {
            idx.column_headers
                .get(col)
                .map(|hs| hs.iter().filter_map(upgrade).collect())
                .unwrap_or_default()
        });
    }
    with_table_index(view, |idx| {
        idx.all_headers.iter().filter_map(upgrade).collect()
    })
}

/// The first row containing column headers is the table's header.
pub(crate) fn header(view: &NshView) -> Option<NshView> {
    with_table_index(view, |idx| {
        idx.header_row
            .and_then(|r| idx.rows.get(r))
            .and_then(upgrade)
    })?
}

/// The number of mounted columns, including a ragged row's extra cells.
pub(crate) fn column_count(view: &NshView) -> usize {
    with_table_index(view, |idx| idx.column_count).unwrap_or(0)
}

/// Visible cells are required for AppKit's cell-based tables.
pub(crate) fn visible_cells(view: &NshView) -> Option<Retained<NSArray>> {
    let cells = if role(view) == Role::Row {
        if let Some(table) = ancestor(view, is_table) {
            let ptr = ns_ptr(view);
            with_table_index(&table, |idx| {
                idx.row_positions.get(&ptr).map(|&r| {
                    idx.row_cells[r]
                        .iter()
                        .filter_map(upgrade)
                        .collect::<Vec<_>>()
                })
            })
            .flatten()
            .unwrap_or_else(|| cells(view))
        } else {
            cells(view)
        }
    } else {
        with_table_index(view, |idx| {
            idx.row_cells
                .iter()
                .flat_map(|row| row.iter().filter_map(upgrade))
                .collect::<Vec<_>>()
        })?
    };
    Some(array(
        &cells.into_iter().filter(NshView::shown).collect::<Vec<_>>(),
    ))
}

/// Stable column objects; their children and headers are read live, so retained
/// AX objects follow insertions, removals, hiding and reordering too.
pub(crate) fn columns(view: &NshView, visible: bool) -> Option<Retained<NSArray>> {
    let (count, shown_cols) = with_table_index(view, |idx| {
        let shown = if visible {
            let mut flags = vec![false; idx.column_count];
            let mut remaining = idx.column_count;
            for row in &idx.row_cells {
                if remaining == 0 {
                    break;
                }
                for (c_idx, cell) in row.iter().enumerate() {
                    if !flags[c_idx] && upgrade(cell).is_some_and(|v| v.shown()) {
                        flags[c_idx] = true;
                        remaining -= 1;
                    }
                }
            }
            Some(flags)
        } else {
            None
        };
        (idx.column_count, shown)
    })?;
    let mut s = view.try_state_mut()?;
    let columns = &mut s.access_mut().columns;
    columns.truncate(count);
    while columns.len() < count {
        let column = Column::alloc(view.ns().mtm()).set_ivars(ColumnState {
            table: Weak::new(view.ns()),
            index: columns.len(),
        });
        // SAFETY: initializing the NSAccessibilityElement superclass.
        let column: Retained<Column> = unsafe { msg_send![super(column), init] };
        column.setAccessibilityElement(true);
        // SAFETY: immutable AppKit role constant.
        unsafe { column.setAccessibilityRole(Some(NSAccessibilityColumnRole)) };
        columns.push(column);
    }
    let columns = columns.clone();
    drop(s);
    Some(NSArray::from_slice(
        &columns
            .iter()
            .enumerate()
            .filter(|(i, _)| {
                shown_cols
                    .as_ref()
                    .is_none_or(|f| f.get(*i).copied().unwrap_or(false))
            })
            .map(|(_, c)| AsRef::<AnyObject>::as_ref(&**c))
            .collect::<Vec<_>>(),
    ))
}

/// One column's weak table link and position in its mounted cells.
#[derive(Debug)]
pub(crate) struct ColumnState {
    // Weak: a column retained by a client must not keep the surface alive.
    table: Weak<NSView>,
    index: usize,
}

define_class!(
    #[unsafe(super(NSAccessibilityElement))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ColumnState]
    #[name = "NshAccessibilityColumn"]
    #[derive(Debug)]
    pub(crate) struct Column;

    impl Column {
        #[unsafe(method_id(accessibilityParent))]
        fn parent(&self) -> Option<Retained<AnyObject>> {
            crate::access::on_main(|| {
                self.ivars().table.load().map(|v| v.into_super().into_super().into_super())
            })
        }

        #[unsafe(method(accessibilityIndex))]
        fn index(&self) -> isize {
            crate::access::on_main(|| {
                self.ivars().index as isize
            })
        }

        #[unsafe(method_id(accessibilityChildren))]
        fn children(&self) -> Option<Retained<NSArray>> {
            crate::access::on_main(|| {
                Some(array(&self.cells()))
            })
        }

        #[unsafe(method_id(accessibilityHeader))]
        fn header(&self) -> Option<Retained<AnyObject>> {
            crate::access::on_main(|| {
                let col = self.ivars().index;
                self.ivars()
                    .table
                    .load()
                    .and_then(|v| NshView::from_ns(&v))
                    .and_then(|table| {
                        with_table_index(&table, |idx| {
                            idx.column_headers
                                .get(col)
                                .and_then(|hs| hs.first())
                                .and_then(upgrade)
                        })?
                    })
                    .map(|v| v.ns().retain().into_super().into_super().into_super())
            })
        }

        #[unsafe(method(accessibilityFrame))]
        fn frame(&self) -> NSRect {
            crate::access::on_main(|| {
                self.cells().iter().map(|c| c.ns().accessibilityFrame()).reduce(|a, b| {
                    let x = a.origin.x.min(b.origin.x);
                    let y = a.origin.y.min(b.origin.y);
                    NSRect::new(
                        objc2_foundation::NSPoint::new(x, y),
                        objc2_foundation::NSSize::new(
                            (a.origin.x + a.size.width).max(b.origin.x + b.size.width) - x,
                            (a.origin.y + a.size.height).max(b.origin.y + b.size.height) - y,
                        ),
                    )
                }).unwrap_or_default()
            })
        }
    }
);

impl Column {
    fn cells(&self) -> Vec<NshView> {
        let col = self.ivars().index;
        self.ivars()
            .table
            .load()
            .and_then(|v| NshView::from_ns(&v))
            .and_then(|table| {
                with_table_index(&table, |idx| {
                    idx.row_cells
                        .iter()
                        .filter_map(|row| row.get(col).and_then(upgrade))
                        .collect()
                })
            })
            .unwrap_or_default()
    }
}
