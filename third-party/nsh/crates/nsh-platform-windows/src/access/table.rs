//! UI Automation table and grid relationships, derived on demand from the
//! mounted accessibility roles.
//!
//! NSH exposes roles (`table`, `grid`, `row`, `cell`, `columnheader`,
//! `rowgroup`) and selection state without explicit row/column indices or
//! spans. Indices count mounted rows and columns only with unit spans,
//! joining horizontally disjoint `row` parts that share a visual band (such
//! as `DataTable`'s fixed and scrolling regions) and ordering rows and cells
//! by their screen position, falling back to reading/tree order when unlaid
//! out. Nested tables and `beyond_root` popups keep independent axes.

use std::{cell::RefCell, cmp::Ordering};

use nsh_core::AccessibilityRole as Role;
use rustc_hash::FxHashMap;

use super::{Control, Part};
use crate::{
    geom::Mat4,
    view::{NshView, WeakView},
};

/// A rectangle `(x, y, width, height)` in table-local points.
type Area = (f32, f32, f32, f32);

/// Tolerance in points for matching row bands and non-overlapping region seams.
const COINCIDE_EPS: f32 = 0.5;

/// Structural snapshot of one table or grid for a single view-tree stamp.
struct TableIndex {
    row_count: usize,
    column_count: usize,
    row_cells: Vec<Vec<WeakView>>,
    cell_positions: FxHashMap<usize, (usize, usize)>,
    column_headers: Vec<Vec<WeakView>>,
    all_headers: Vec<WeakView>,
}

#[derive(Default)]
struct TableCache {
    stamp: (u64, u64),
    tables: FxHashMap<usize, TableIndex>,
}

thread_local! {
    /// Cached per-table indices for consecutive UIA Grid/Table queries on an
    /// unchanged view tree, avoiding repeated O(R * C) subtree walks.
    static TABLE_CACHE: RefCell<TableCache> = RefCell::default();
}

/// Drops cached table indices (called on mount batches and structural changes).
pub(crate) fn clear_cache() {
    TABLE_CACHE.with(|c| c.borrow_mut().tables.clear());
}

/// A cell's owning table/grid and zero-based coordinates.
pub(crate) struct CellInfo {
    pub(crate) table: NshView,
    pub(crate) row: usize,
    pub(crate) column: usize,
}

/// Result of looking up `(row, column)` in a table or grid.
pub(crate) enum ItemLookup {
    Found(NshView),
    /// Coordinates are in bounds, but that row has no cell at `column`.
    Empty,
    /// Coordinates are negative or outside `(row_count, column_count)`.
    OutOfRange,
}

fn role_of(view: &NshView) -> Role {
    view.try_state()
        .map_or(Role::None, |s| s.props.accessibility.role)
}

fn is_table_role(role: Role) -> bool {
    matches!(role, Role::Table | Role::Grid)
}

fn is_structural(role: Role) -> bool {
    matches!(
        role,
        Role::Table | Role::Grid | Role::Row | Role::Cell | Role::ColumnHeader
    )
}

/// True when `view` is an exposed table or grid element.
pub(crate) fn is_table(view: &NshView) -> bool {
    view.try_state().is_some_and(|s| {
        matches!(
            super::part(&s),
            Part::Element(Control::Table | Control::Grid)
        )
    })
}

fn intersect(a: Area, b: Area) -> Area {
    let x = a.0.max(b.0);
    let y = a.1.max(b.1);
    let r = (a.0 + a.2).min(b.0 + b.2);
    let bottom = (a.1 + a.3).min(b.1 + b.3);
    (x, y, (r - x).max(0.0), (bottom - y).max(0.0))
}

fn clamp_range(v: f32, lo: f32, hi: f32) -> f32 {
    if lo <= hi { v.clamp(lo, hi) } else { lo }
}

fn clip_x(clip: Option<Area>) -> Option<(f32, f32)> {
    clip.map(|c| (c.0, c.0 + c.2))
}

fn clip_y(clip: Option<Area>) -> Option<(f32, f32)> {
    clip.map(|c| (c.1, c.1 + c.3))
}

/// Visual ordering key along one axis: the clamped midpoint inside the
/// ancestor clip band, the clip band center (separating overscan from adjacent
/// bands), and the unclipped origin (ordering overscan items within a band).
fn axis_sort_key(origin: f32, size: f32, clip: Option<(f32, f32)>) -> (f32, f32, f32) {
    let mid = origin + size * 0.5;
    match clip {
        Some((lo, hi)) => (clamp_range(mid, lo, hi), (lo + hi) * 0.5, origin),
        None => (mid, mid, origin),
    }
}

fn cmp_axis_key(a: (f32, f32, f32), b: (f32, f32, f32)) -> Ordering {
    a.0.total_cmp(&b.0)
        .then_with(|| a.1.total_cmp(&b.1))
        .then_with(|| a.2.total_cmp(&b.2))
}

struct PlacedView {
    view: NshView,
    to_table: Mat4,
    bounds: Area,
    clip: Option<Area>,
    visit_order: usize,
}

/// Collects exposed descendants matching `accepts` in reading/tree order along
/// with their table-local transform, bounds, and accumulated ancestor clip,
/// traversing `rowgroup` and plain layout wrappers while stopping at hidden
/// subtrees, `beyond_root` popups, and other structural table elements.
/// Sets `complete` to `false` if any view state could not be borrowed.
fn descendants_placed(
    root: &NshView,
    start_to_table: Mat4,
    start_clip: Option<Area>,
    clip_root: bool,
    accepts: fn(Role) -> bool,
    next_order: &mut usize,
    complete: &mut bool,
) -> Vec<PlacedView> {
    struct Collector<'a> {
        accepts: fn(Role) -> bool,
        next_order: &'a mut usize,
        complete: &'a mut bool,
        out: Vec<PlacedView>,
    }

    fn gather(
        parent: &NshView,
        parent_to_table: Mat4,
        parent_clip: Option<Area>,
        clip_parent: bool,
        collector: &mut Collector<'_>,
    ) {
        let Some(state) = parent.try_state() else {
            *collector.complete = false;
            return;
        };
        if super::part(&state) == Part::Hidden {
            return;
        }
        // Skip 0x0 clipping containers so unlaid-out unit tests behave as
        // unclipped while still keeping squeezed regions (e.g. w=0, h>0).
        let mut next_clip = parent_clip;
        if clip_parent
            && state.clips()
            && (state.frame.size.width.0 > 0.0 || state.frame.size.height.0 > 0.0)
            && let Some(b) = parent_to_table.bounds(
                0.0,
                0.0,
                state.frame.size.width.0,
                state.frame.size.height.0,
            )
        {
            next_clip = Some(match parent_clip {
                Some(prev) => intersect(prev, b),
                None => b,
            });
        }
        drop(state);
        parent.with_children_in_reading_order(|kids| {
            for child in kids {
                let (Some(ps), Some(cs)) = (parent.try_state(), child.try_state()) else {
                    *collector.complete = false;
                    continue;
                };
                if cs.props.beyond_root {
                    continue;
                }
                let p = super::part(&cs);
                if p == Part::Hidden {
                    continue;
                }
                let child_to_table = Mat4::mul(&ps.child_matrix(&cs), &parent_to_table);
                let bounds = child_to_table
                    .bounds(0.0, 0.0, cs.frame.size.width.0, cs.frame.size.height.0)
                    .unwrap_or((0.0, 0.0, 0.0, 0.0));
                let r = cs.props.accessibility.role;
                drop(cs);
                drop(ps);
                if (collector.accepts)(r) && matches!(p, Part::Element(_)) {
                    let visit_order = *collector.next_order;
                    *collector.next_order += 1;
                    collector.out.push(PlacedView {
                        view: child.clone(),
                        to_table: child_to_table,
                        bounds,
                        clip: next_clip,
                        visit_order,
                    });
                } else if !is_structural(r) {
                    gather(child, child_to_table, next_clip, true, collector);
                }
            }
        });
    }
    let mut collector = Collector {
        accepts,
        next_order,
        complete,
        out: Vec::new(),
    };
    gather(root, start_to_table, start_clip, clip_root, &mut collector);
    collector.out
}

fn same_clip_y(a: Option<Area>, b: Option<Area>) -> bool {
    match (clip_y(a), clip_y(b)) {
        (None, None) => true,
        (Some((a0, a1)), Some((b0, b1))) => {
            (a0 - b0).abs() <= COINCIDE_EPS && (a1 - b1).abs() <= COINCIDE_EPS
        }
        _ => false,
    }
}

fn effective_x(row: &PlacedView) -> (f32, f32) {
    let x0 = row.bounds.0;
    let x1 = row.bounds.0 + row.bounds.2;
    match clip_x(row.clip) {
        Some((c0, c1)) => (x0.max(c0), x1.min(c1)),
        None => (x0, x1),
    }
}

fn horizontally_disjoint(a: (f32, f32), b: (f32, f32)) -> bool {
    a.1.min(b.1) - a.0.max(b.0) <= COINCIDE_EPS
}

struct LogicalRow {
    parts: Vec<PlacedView>,
    has_geometry: bool,
    y_key: (f32, f32, f32),
}

/// Joins horizontally disjoint `Row` parts that share a visual band and
/// vertical clip, ordering rows top-to-bottom on screen. Unlaid-out `0x0` rows
/// never merge and keep reading/tree order.
fn join_rows(mut raw_rows: Vec<PlacedView>) -> Vec<Vec<PlacedView>> {
    if !raw_rows.iter().any(|r| r.bounds.3 > 0.0) {
        return raw_rows.into_iter().map(|r| vec![r]).collect();
    }
    raw_rows.sort_by(|a, b| {
        (a.bounds.3 <= 0.0)
            .cmp(&(b.bounds.3 <= 0.0))
            .then_with(|| {
                cmp_axis_key(
                    axis_sort_key(a.bounds.1, a.bounds.3, clip_y(a.clip)),
                    axis_sort_key(b.bounds.1, b.bounds.3, clip_y(b.clip)),
                )
            })
            .then_with(|| a.visit_order.cmp(&b.visit_order))
    });
    let mut logical: Vec<LogicalRow> = Vec::with_capacity(raw_rows.len());
    for row in raw_rows {
        let has_geo = row.bounds.3 > 0.0;
        let y_key = axis_sort_key(row.bounds.1, row.bounds.3, clip_y(row.clip));
        if has_geo {
            let ex = effective_x(&row);
            let mut target = None;
            for (i, lr) in logical.iter().enumerate().rev() {
                if !lr.has_geometry
                    || (y_key.0 - lr.y_key.0).abs() > COINCIDE_EPS
                    || (y_key.1 - lr.y_key.1).abs() > COINCIDE_EPS
                {
                    break;
                }
                if same_clip_y(lr.parts[0].clip, row.clip)
                    && (lr.parts[0].bounds.1 - row.bounds.1).abs() <= COINCIDE_EPS
                    && lr
                        .parts
                        .iter()
                        .all(|p| horizontally_disjoint(effective_x(p), ex))
                {
                    target = Some(i);
                    break;
                }
            }
            if let Some(i) = target {
                logical[i].parts.push(row);
                continue;
            }
        }
        logical.push(LogicalRow {
            parts: vec![row],
            has_geometry: has_geo,
            y_key,
        });
    }
    logical.into_iter().map(|lr| lr.parts).collect()
}

fn build_index(table: &NshView) -> (TableIndex, bool) {
    let mut complete = true;
    let mut row_order = 0usize;
    let raw_rows = descendants_placed(
        table,
        Mat4::IDENTITY,
        None,
        false,
        |r| r == Role::Row,
        &mut row_order,
        &mut complete,
    );
    let logical_rows = join_rows(raw_rows);
    let mut row_cells = Vec::with_capacity(logical_rows.len());
    let mut cell_positions = FxHashMap::default();
    let mut column_count = 0usize;
    let mut column_headers: Vec<Vec<WeakView>> = Vec::new();
    let mut all_headers = Vec::new();

    for (r_idx, row_parts) in logical_rows.into_iter().enumerate() {
        let mut raw_cells = Vec::new();
        let mut cell_order = 0usize;
        for part in row_parts {
            raw_cells.extend(descendants_placed(
                &part.view,
                part.to_table,
                part.clip,
                true,
                |r| matches!(r, Role::Cell | Role::ColumnHeader),
                &mut cell_order,
                &mut complete,
            ));
        }
        if raw_cells
            .iter()
            .any(|c| c.bounds.2 > 0.0 || c.bounds.3 > 0.0)
        {
            raw_cells.sort_by(|a, b| {
                cmp_axis_key(
                    axis_sort_key(a.bounds.0, a.bounds.2, clip_x(a.clip)),
                    axis_sort_key(b.bounds.0, b.bounds.2, clip_x(b.clip)),
                )
                .then_with(|| a.visit_order.cmp(&b.visit_order))
            });
        }
        if raw_cells.len() > column_count {
            column_count = raw_cells.len();
            column_headers.resize_with(column_count, Vec::new);
        }
        let mut c_weaks = Vec::with_capacity(raw_cells.len());
        for (c_idx, cell) in raw_cells.into_iter().enumerate() {
            cell_positions.insert(cell.view.ptr_id(), (r_idx, c_idx));
            let weak = cell.view.downgrade();
            if role_of(&cell.view) == Role::ColumnHeader {
                column_headers[c_idx].push(weak.clone());
                all_headers.push(weak.clone());
            }
            c_weaks.push(weak);
        }
        row_cells.push(c_weaks);
    }

    (
        TableIndex {
            row_count: row_cells.len(),
            column_count,
            row_cells,
            cell_positions,
            column_headers,
            all_headers,
        },
        complete,
    )
}

fn with_table_index<R>(table: &NshView, f: impl FnOnce(&TableIndex) -> R) -> Option<R> {
    if !is_table(table) {
        return None;
    }
    let key = table.ptr_id();
    let now = (crate::view::change_stamp(), crate::view::state_stamp());
    let mut f = Some(f);
    let hit = TABLE_CACHE.with(|c| {
        let cache = c.borrow();
        if cache.stamp == now {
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
            if cache.stamp != now {
                cache.tables.clear();
                cache.stamp = now;
            }
            cache.tables.insert(key, index);
        });
    }
    Some(res)
}

/// Walks upward through non-structural, visible ancestors inside the same
/// window/popup boundary to find the nearest exposed element matching `accepts`.
fn ancestor(view: &NshView, accepts: fn(Role) -> bool) -> Option<NshView> {
    let mut cur = view.clone();
    loop {
        if cur.try_state()?.props.beyond_root {
            return None;
        }
        let parent = cur.parent_view()?;
        let ps = parent.try_state()?;
        let p = super::part(&ps);
        if p == Part::Hidden {
            return None;
        }
        let r = ps.props.accessibility.role;
        drop(ps);
        if accepts(r) && matches!(p, Part::Element(_)) {
            return Some(parent);
        }
        if is_structural(r) {
            return None;
        }
        cur = parent;
    }
}

fn is_exposed_cell(view: &NshView) -> bool {
    view.try_state().is_some_and(|s| {
        matches!(
            super::part(&s),
            Part::Element(Control::Cell | Control::ColumnHeader)
        )
    })
}

/// `(row_count, column_count)` of an exposed table or grid.
pub(crate) fn dimensions(table: &NshView) -> Option<(usize, usize)> {
    with_table_index(table, |idx| (idx.row_count, idx.column_count))
}

/// Looks up the cell at `(row, column)` in an exposed table or grid.
pub(crate) fn item(table: &NshView, row: i32, column: i32) -> Option<ItemLookup> {
    with_table_index(table, |idx| {
        if row < 0 || column < 0 {
            return ItemLookup::OutOfRange;
        }
        let (r, c) = (row as usize, column as usize);
        if r >= idx.row_count || c >= idx.column_count {
            return ItemLookup::OutOfRange;
        }
        match idx
            .row_cells
            .get(r)
            .and_then(|cells| cells.get(c))
            .and_then(WeakView::upgrade)
        {
            Some(view) => ItemLookup::Found(view),
            None => ItemLookup::Empty,
        }
    })
}

/// All exposed column header cells of a table or grid, in row-major order.
pub(crate) fn table_column_headers(table: &NshView) -> Option<Vec<NshView>> {
    with_table_index(table, |idx| {
        idx.all_headers
            .iter()
            .filter_map(WeakView::upgrade)
            .collect()
    })
}

/// Owning table/grid and zero-based `(row, column)` of an exposed cell or
/// column header. Returns `None` for standalone cells outside a table.
pub(crate) fn cell_info(cell: &NshView) -> Option<CellInfo> {
    if !is_exposed_cell(cell) {
        return None;
    }
    let row_view = ancestor(cell, |r| r == Role::Row)?;
    let table_view = ancestor(&row_view, is_table_role)?;
    let ptr = cell.ptr_id();
    let (row, column) =
        with_table_index(&table_view, |idx| idx.cell_positions.get(&ptr).copied())??;
    Some(CellInfo {
        table: table_view,
        row,
        column,
    })
}

/// Column header cells for `cell`'s column, excluding `cell` itself so a
/// header cell never reports itself as its own header.
pub(crate) fn cell_column_headers(cell: &NshView) -> Option<Vec<NshView>> {
    if !is_exposed_cell(cell) {
        return None;
    }
    let row_view = ancestor(cell, |r| r == Role::Row)?;
    let table_view = ancestor(&row_view, is_table_role)?;
    let ptr = cell.ptr_id();
    with_table_index(&table_view, |idx| {
        let &(_, col) = idx.cell_positions.get(&ptr)?;
        Some(
            idx.column_headers
                .get(col)
                .map(|headers| {
                    headers
                        .iter()
                        .filter_map(WeakView::upgrade)
                        .filter(|h| h != cell)
                        .collect()
                })
                .unwrap_or_default(),
        )
    })?
}

#[cfg(test)]
mod tests {
    use nsh_core::{Accessibility, AccessibilityRole as Role, ViewKind, ViewProps};

    use super::*;

    fn make_view(id: nsh_core::NodeId, kind: ViewKind, role: Role) -> NshView {
        let v = NshView::new(id, kind);
        *v.state_mut().props = ViewProps {
            accessibility: Accessibility {
                role,
                ..Default::default()
            },
            ..Default::default()
        };
        v
    }

    fn cache_contains(table: &NshView) -> bool {
        TABLE_CACHE.with(|c| c.borrow().tables.contains_key(&table.ptr_id()))
    }

    #[test]
    fn cache_reuses_snapshot_and_invalidates_on_mutation() {
        clear_cache();
        let table = make_view(1, ViewKind::View, Role::Table);
        let row = make_view(2, ViewKind::View, Role::Row);
        let cell = make_view(3, ViewKind::View, Role::Cell);
        cell.insert_before(&row, None);
        row.insert_before(&table, None);

        assert_eq!(dimensions(&table), Some((1, 1)));
        assert!(cache_contains(&table));

        // Unchanged query keeps the cached entry.
        assert_eq!(dimensions(&table), Some((1, 1)));
        assert!(cache_contains(&table));

        // Hiding the row bumps state_stamp and updates dimensions.
        row.state_mut().style.hidden = true;
        assert_eq!(dimensions(&table), Some((0, 0)));
        assert!(cache_contains(&table));

        row.state_mut().style.hidden = false;
        assert_eq!(dimensions(&table), Some((1, 1)));

        // Adding a second cell updates column count immediately.
        let cell2 = make_view(4, ViewKind::View, Role::Cell);
        cell2.insert_before(&row, None);
        assert_eq!(dimensions(&table), Some((1, 2)));

        clear_cache();
        assert!(!cache_contains(&table));
    }

    #[test]
    fn borrowed_descendant_does_not_panic_or_poison_cache() {
        clear_cache();
        let table = make_view(10, ViewKind::View, Role::Table);
        let row = make_view(11, ViewKind::View, Role::Row);
        let cell_a = make_view(12, ViewKind::View, Role::Cell);
        let cell_b = make_view(13, ViewKind::View, Role::Cell);
        cell_a.insert_before(&row, None);
        cell_b.insert_before(&row, None);
        row.insert_before(&table, None);

        // Holding a mutable borrow on one cell skips it without panicking or
        // caching the incomplete snapshot.
        let held = cell_a.state_mut();
        assert_eq!(dimensions(&table), Some((1, 1)));
        assert!(!cache_contains(&table));
        assert!(cell_info(&cell_a).is_none());
        drop(held);

        assert_eq!(dimensions(&table), Some((1, 2)));
        assert!(cache_contains(&table));
        let info = cell_info(&cell_b).expect("cell_b info");
        assert_eq!((info.row, info.column), (0, 1));
    }

    #[test]
    fn scroll_wrapper_orders_rows_in_screen_order() {
        clear_cache();
        let table = make_view(20, ViewKind::View, Role::Table);
        let scroll = make_view(21, ViewKind::Scroll, Role::None);
        scroll.insert_before(&table, None);

        let r1 = make_view(22, ViewKind::View, Role::Row);
        r1.state_mut().frame = crate::geom::rect(0.0, 60.0, 100.0, 24.0);
        let c1 = make_view(23, ViewKind::View, Role::Cell);
        c1.insert_before(&r1, None);
        r1.insert_before(&scroll, None);

        let r2 = make_view(24, ViewKind::View, Role::Row);
        r2.state_mut().frame = crate::geom::rect(0.0, 10.0, 100.0, 24.0);
        let c2 = make_view(25, ViewKind::View, Role::Cell);
        c2.insert_before(&r2, None);
        r2.insert_before(&scroll, None);

        // r2 sits above r1 visually, so it takes row index 0.
        assert_eq!(cell_info(&c2).map(|i| (i.row, i.column)), Some((0, 0)));
        assert_eq!(cell_info(&c1).map(|i| (i.row, i.column)), Some((1, 0)));
    }

    fn placed(id: nsh_core::NodeId, role: Role, x: f32, y: f32, w: f32, h: f32) -> NshView {
        let v = make_view(id, ViewKind::View, role);
        v.state_mut().frame = crate::geom::rect(x, y, w, h);
        v
    }

    fn clipped(id: nsh_core::NodeId, x: f32, y: f32, w: f32, h: f32) -> NshView {
        let v = make_view(id, ViewKind::View, Role::None);
        let mut s = v.state_mut();
        s.frame = crate::geom::rect(x, y, w, h);
        s.style.overflow_hidden = true;
        drop(s);
        v
    }

    fn labelled(
        id: nsh_core::NodeId,
        role: Role,
        label: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    ) -> NshView {
        let v = placed(id, role, x, y, w, h);
        v.state_mut().props.accessibility.label = Some(label.into());
        v
    }

    #[test]
    fn split_region_rows_join_and_order_by_screen_position() {
        clear_cache();
        // Mirrors DataTable: body precedes header in tree order; Scroll
        // precedes Fixed and End; Lead has 0 cells.
        let grid = placed(100, Role::Grid, 0.0, 0.0, 440.0, 220.0);

        let body = clipped(101, 0.0, 30.0, 440.0, 190.0);
        let body_scroll = clipped(102, 160.0, 0.0, 200.0, 190.0);
        let body_scroll_inner = placed(103, Role::None, -40.0, 0.0, 400.0, 190.0);
        let body_fixed = clipped(104, 40.0, 0.0, 120.0, 190.0);
        let body_end = clipped(105, 360.0, 0.0, 80.0, 190.0);
        let body_lead = clipped(106, 0.0, 0.0, 40.0, 190.0);

        // Recycled body rows in scrambled tree order, including an overscan row
        // whose unclipped table-local y equals 0.0 (matching the header row).
        // Row slots: visual row 10 (y=-30 -> table y=0), row 11 (y=0 -> table y=30),
        // row 12 (y=30 -> table y=60).
        let row_specs = [(12usize, 30.0f32), (10, -30.0), (11, 0.0)];
        let mut next_id = 200u32;
        let mut id = || {
            let cur = next_id;
            next_id += 1;
            cur
        };

        let mut expected_cells: Vec<(usize, usize, NshView, &str)> = Vec::new();
        for (row_num, rel_y) in row_specs {
            let visual_row = row_num - 9; // 1..=3 (row 0 is header)

            let s_row = placed(id(), Role::Row, 0.0, rel_y, 400.0, 30.0);
            // Overscan cell whose unclipped x lands behind Fixed, plus visible
            // scrolling cell and overscan cell behind End.
            let c_price = labelled(id(), Role::Cell, "Price", -20.0, 0.0, 80.0, 30.0);
            let c_chg = labelled(id(), Role::Cell, "Chg", 60.0, 0.0, 80.0, 30.0);
            let c_vol = labelled(id(), Role::Cell, "Vol", 240.0, 0.0, 80.0, 30.0);
            // Insert out of x order to simulate recycled col_slots.
            c_vol.insert_before(&s_row, None);
            c_price.insert_before(&s_row, None);
            c_chg.insert_before(&s_row, None);
            s_row.insert_before(&body_scroll_inner, None);

            let f_row = placed(id(), Role::Row, 0.0, rel_y, 120.0, 30.0);
            let c_id = labelled(id(), Role::Cell, "ID", 0.0, 0.0, 50.0, 30.0);
            let c_sym = labelled(id(), Role::Cell, "Symbol", 50.0, 0.0, 70.0, 30.0);
            c_id.insert_before(&f_row, None);
            c_sym.insert_before(&f_row, None);
            f_row.insert_before(&body_fixed, None);

            let e_row = placed(id(), Role::Row, 0.0, rel_y, 80.0, 30.0);
            let c_act = labelled(id(), Role::Cell, "Action", 0.0, 0.0, 80.0, 30.0);
            c_act.insert_before(&e_row, None);
            e_row.insert_before(&body_end, None);

            let l_row = placed(id(), Role::Row, 0.0, rel_y, 40.0, 30.0);
            l_row.insert_before(&body_lead, None);

            expected_cells.push((visual_row, 0, c_id, "ID"));
            expected_cells.push((visual_row, 1, c_sym, "Symbol"));
            expected_cells.push((visual_row, 2, c_price, "Price"));
            expected_cells.push((visual_row, 3, c_chg, "Chg"));
            expected_cells.push((visual_row, 4, c_vol, "Vol"));
            expected_cells.push((visual_row, 5, c_act, "Action"));
        }

        body_scroll_inner.insert_before(&body_scroll, None);
        body_scroll.insert_before(&body, None);
        body_fixed.insert_before(&body, None);
        body_end.insert_before(&body, None);
        body_lead.insert_before(&body, None);
        body.insert_before(&grid, None);

        // Header follows body in tree order, with Scroll before Fixed and End.
        let header = clipped(110, 0.0, 0.0, 440.0, 30.0);
        let h_scroll = clipped(111, 160.0, 0.0, 200.0, 30.0);
        let h_scroll_inner = placed(112, Role::None, -40.0, 0.0, 400.0, 30.0);
        let h_scroll_row = placed(id(), Role::Row, 0.0, 0.0, 400.0, 30.0);
        let h_price = labelled(id(), Role::ColumnHeader, "Price", -20.0, 0.0, 80.0, 30.0);
        let h_chg = labelled(id(), Role::ColumnHeader, "Chg", 60.0, 0.0, 80.0, 30.0);
        let h_vol = labelled(id(), Role::ColumnHeader, "Vol", 240.0, 0.0, 80.0, 30.0);
        h_price.insert_before(&h_scroll_row, None);
        h_chg.insert_before(&h_scroll_row, None);
        h_vol.insert_before(&h_scroll_row, None);
        h_scroll_row.insert_before(&h_scroll_inner, None);
        h_scroll_inner.insert_before(&h_scroll, None);

        let h_fixed = clipped(113, 40.0, 0.0, 120.0, 30.0);
        let h_fixed_row = placed(id(), Role::Row, 0.0, 0.0, 120.0, 30.0);
        let h_id = labelled(id(), Role::ColumnHeader, "ID", 0.0, 0.0, 50.0, 30.0);
        let h_sym = labelled(id(), Role::ColumnHeader, "Symbol", 50.0, 0.0, 70.0, 30.0);
        h_id.insert_before(&h_fixed_row, None);
        h_sym.insert_before(&h_fixed_row, None);
        h_fixed_row.insert_before(&h_fixed, None);

        let h_end = clipped(114, 360.0, 0.0, 80.0, 30.0);
        let h_end_row = placed(id(), Role::Row, 0.0, 0.0, 80.0, 30.0);
        let h_act = labelled(id(), Role::ColumnHeader, "Action", 0.0, 0.0, 80.0, 30.0);
        h_act.insert_before(&h_end_row, None);
        h_end_row.insert_before(&h_end, None);

        h_scroll.insert_before(&header, None);
        h_fixed.insert_before(&header, None);
        h_end.insert_before(&header, None);
        header.insert_before(&grid, None);

        assert_eq!(dimensions(&grid), Some((4, 6)));
        let header_names: Vec<String> = table_column_headers(&grid)
            .unwrap()
            .into_iter()
            .map(|h| {
                h.state()
                    .props
                    .accessibility
                    .label
                    .as_deref()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        assert_eq!(
            header_names,
            ["ID", "Symbol", "Price", "Chg", "Vol", "Action"]
        );

        for (exp_r, exp_c, cell, exp_header) in expected_cells {
            let info = cell_info(&cell).expect("cell info");
            assert_eq!((info.row, info.column), (exp_r, exp_c));
            let headers = cell_column_headers(&cell).expect("cell headers");
            assert_eq!(headers.len(), 1);
            assert_eq!(
                headers[0].state().props.accessibility.label.as_deref(),
                Some(exp_header)
            );
        }
    }

    #[test]
    fn table_with_unclipped_header_scrolled_body_and_unclipped_footer() {
        clear_cache();
        let table = placed(300, Role::Table, 0.0, 0.0, 200.0, 160.0);

        let footer = placed(301, Role::Row, 0.0, 130.0, 200.0, 30.0);
        let f_cell = placed(302, Role::Cell, 0.0, 0.0, 200.0, 30.0);
        f_cell.insert_before(&footer, None);
        footer.insert_before(&table, None);

        let body = clipped(303, 0.0, 30.0, 200.0, 100.0);
        let b_bot = placed(304, Role::Row, 0.0, 100.0, 200.0, 30.0); // table y=130
        let b_bot_c = placed(305, Role::Cell, 0.0, 0.0, 200.0, 30.0);
        b_bot_c.insert_before(&b_bot, None);
        b_bot.insert_before(&body, None);

        let b_top = placed(306, Role::Row, 0.0, -30.0, 200.0, 30.0); // table y=0
        let b_top_c = placed(307, Role::Cell, 0.0, 0.0, 200.0, 30.0);
        b_top_c.insert_before(&b_top, None);
        b_top.insert_before(&body, None);

        let b_mid = placed(308, Role::Row, 0.0, 20.0, 200.0, 30.0); // table y=50
        let b_mid_c = placed(309, Role::Cell, 0.0, 0.0, 200.0, 30.0);
        b_mid_c.insert_before(&b_mid, None);
        b_mid.insert_before(&body, None);
        body.insert_before(&table, None);

        let header = placed(310, Role::Row, 0.0, 0.0, 200.0, 30.0);
        let h_cell = placed(311, Role::ColumnHeader, 0.0, 0.0, 200.0, 30.0);
        h_cell.insert_before(&header, None);
        header.insert_before(&table, None);

        assert_eq!(dimensions(&table), Some((5, 1)));
        assert_eq!(cell_info(&h_cell).map(|i| i.row), Some(0));
        assert_eq!(cell_info(&b_top_c).map(|i| i.row), Some(1));
        assert_eq!(cell_info(&b_mid_c).map(|i| i.row), Some(2));
        assert_eq!(cell_info(&b_bot_c).map(|i| i.row), Some(3));
        assert_eq!(cell_info(&f_cell).map(|i| i.row), Some(4));
    }

    #[test]
    fn overlapping_rows_and_unlaid_out_rows_do_not_merge() {
        clear_cache();
        // Unlaid-out 0x0 rows stay separate in tree order.
        let t0 = make_view(400, ViewKind::View, Role::Table);
        let r0a = make_view(401, ViewKind::View, Role::Row);
        let c0a = make_view(402, ViewKind::View, Role::Cell);
        c0a.insert_before(&r0a, None);
        r0a.insert_before(&t0, None);
        let r0b = make_view(403, ViewKind::View, Role::Row);
        let c0b = make_view(404, ViewKind::View, Role::Cell);
        c0b.insert_before(&r0b, None);
        r0b.insert_before(&t0, None);
        assert_eq!(dimensions(&t0), Some((2, 1)));
        assert_eq!(cell_info(&c0a).map(|i| i.row), Some(0));
        assert_eq!(cell_info(&c0b).map(|i| i.row), Some(1));

        // Laid-out overlapping full-width rows at the same y stay separate.
        let t1 = placed(410, Role::Table, 0.0, 0.0, 200.0, 60.0);
        let r1a = placed(411, Role::Row, 0.0, 0.0, 200.0, 30.0);
        let c1a = placed(412, Role::Cell, 0.0, 0.0, 200.0, 30.0);
        c1a.insert_before(&r1a, None);
        r1a.insert_before(&t1, None);
        let r1b = placed(413, Role::Row, 0.0, 0.0, 200.0, 30.0);
        let c1b = placed(414, Role::Cell, 0.0, 0.0, 200.0, 30.0);
        c1b.insert_before(&r1b, None);
        r1b.insert_before(&t1, None);
        assert_eq!(dimensions(&t1), Some((2, 1)));
        assert_eq!(cell_info(&c1a).map(|i| i.row), Some(0));
        assert_eq!(cell_info(&c1b).map(|i| i.row), Some(1));
    }
}
