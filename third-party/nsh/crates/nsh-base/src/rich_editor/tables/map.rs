//! `TableMap`, after prosemirror-tables' `tablemap.ts`: a table's grid of
//! slots, each naming the cell that covers it, so code can move by rows
//! and columns through cells that span several of them.
//!
//! Ported from prosemirror-tables (MIT, © Marijn Haverbeke and others).

#[cfg(test)]
use std::cell::Cell;
use std::sync::Arc;

use nsh_core::prelude::{Points, px};
use rustc_hash::FxHashSet;
use serde_json::Value;

use super::{TableRole, table_role};
use crate::rich_editor::model::Node;

/// A rectangle of a table's grid, in slots: columns `left..right`, rows
/// `top..bottom`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Rect {
    /// The first column.
    pub left: usize,
    /// The first row.
    pub top: usize,
    /// The column after the last.
    pub right: usize,
    /// The row after the last.
    pub bottom: usize,
}

impl Rect {
    /// The rectangle of columns `left..right` and rows `top..bottom`.
    pub fn new(left: usize, top: usize, right: usize, bottom: usize) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
}

/// What is wrong with a table's shape, as [`TableMap`] finds it and
/// `fix_tables` repairs it. Positions are relative to the table's
/// content, as the map's.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum TableProblem {
    /// The cell at `pos` (in row `row`) covers `n` slots that another
    /// cell covers already.
    Collision {
        /// The row the cell starts in.
        row: usize,
        /// The cell.
        pos: usize,
        /// The slots too many.
        n: usize,
    },
    /// Row `row` is `n` slots short of the table's width.
    Missing {
        /// The row.
        row: usize,
        /// The slots missing.
        n: usize,
    },
    /// The cell at `pos` spans `n` rows past the table's end.
    OverlongRowspan {
        /// The cell.
        pos: usize,
        /// The rows too many.
        n: usize,
    },
    /// The cell at `pos` disagrees with its columns' widths; `colwidth`
    /// is what it should have (0 for a column of no known width).
    ColwidthMismatch {
        /// The cell.
        pos: usize,
        /// The widths its columns should have.
        colwidth: Vec<Points>,
    },
    /// The table has no rows or no columns.
    ZeroSized,
    /// The table's grid would hold more than [`TableMap::MAX_SLOTS`]
    /// slots; its map is left empty (no rows, no columns) and nothing is
    /// repaired.
    TooLarge,
}

/// A table's grid (prosemirror-tables' `TableMap`): `width` × `height`
/// slots, row by row, each holding the position of the cell covering it,
/// relative to the start of the table's content (the position of the
/// first row is 0, of its first cell 1). A cell spanning several columns
/// or rows covers several slots.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct TableMap {
    /// The columns.
    pub width: usize,
    /// The rows.
    pub height: usize,
    /// The cell covering each slot, row by row.
    pub map: Vec<usize>,
    /// What is wrong with the table's shape; empty for a sound table.
    pub problems: Vec<TableProblem>,
    /// Every cell's rectangle indexed by relative cell offset, sorted by
    /// offset for O(log C) lookups in [`TableMap::try_find_cell`].
    rects: Vec<(usize, Rect)>,
    /// First non-zero `colwidth` per column in slot order.
    col_widths: Vec<Option<Points>>,
}

impl PartialEq for TableMap {
    fn eq(&self, other: &Self) -> bool {
        self.width == other.width
            && self.height == other.height
            && self.map == other.map
            && self.problems == other.problems
    }
}

#[cfg(test)]
thread_local! {
    static COMPUTED: Cell<usize> = const { Cell::new(0) };
}

impl TableMap {
    /// The most slots a map holds (`width` × `height`). A grid past it
    /// comes from spans no editor writes (a document read from untrusted
    /// JSON), and allocating it could exhaust memory.
    pub const MAX_SLOTS: usize = 1 << 20;

    /// Whether a grid of `width` × `height` slots can be mapped.
    pub(crate) fn fits(width: usize, height: usize) -> bool {
        width
            .checked_mul(height)
            .is_some_and(|slots| slots <= Self::MAX_SLOTS)
    }

    /// The map of `table` (a node whose type's `tableRole` is `table`).
    ///
    /// Computes the map on every call so no table subtrees or schemas are
    /// kept alive by a global cache. Model callers share per-`EditorState`
    /// maps via `EditorState::table_map`, and the view memoizes per drawn
    /// table (`view/table.rs`).
    pub fn get(table: &Node) -> Arc<TableMap> {
        Arc::new(Self::compute(table))
    }

    #[cfg(test)]
    pub(crate) fn compute_count() -> usize {
        COMPUTED.with(Cell::get)
    }

    #[cfg(test)]
    pub(crate) fn reset_compute_count() {
        COMPUTED.with(|n| n.set(0));
    }

    /// The map of `table`, computed (prosemirror-tables' `computeMap`).
    pub fn compute(table: &Node) -> TableMap {
        #[cfg(test)]
        COMPUTED.with(|n| n.set(n.get() + 1));
        let width = find_width(table);
        let height = table.child_count();
        if !Self::fits(width, height) {
            return TableMap {
                width: 0,
                height: 0,
                map: Vec::new(),
                problems: vec![TableProblem::TooLarge],
                rects: Vec::new(),
                col_widths: Vec::new(),
            };
        }
        let mut map = vec![0usize; width * height];
        // Which slots are filled: a cell at relative position 0 is
        // impossible (the first row starts there), but the map keeps 0
        // for an empty slot as prosemirror-tables does.
        let mut problems = Vec::new();
        // Per column: the width most cells give it and how many do.
        let mut col_widths: Vec<Option<(f64, usize)>> = vec![None; width];
        let mut first_col_widths: Vec<Option<Points>> = vec![None; width];
        let mut rects: Vec<(usize, Rect)> = Vec::new();
        let mut has_collision = false;
        let mut map_pos = 0;
        let mut pos = 0;
        for row in 0..height {
            let row_node = table.child(row);
            pos += 1;
            let mut i = 0;
            loop {
                while map_pos < map.len() && map[map_pos] != 0 {
                    map_pos += 1;
                }
                if i == row_node.child_count() {
                    break;
                }
                let cell = row_node.child(i);
                let (colspan, rowspan) = (colspan(cell), rowspan(cell));
                let colwidth = colwidth(cell);
                let cell_start = map_pos;
                for h in 0..rowspan {
                    if h + row >= height {
                        problems.push(TableProblem::OverlongRowspan {
                            pos,
                            n: rowspan - h,
                        });
                        break;
                    }
                    let start = map_pos + h * width;
                    for w in 0..colspan {
                        let slot = start + w;
                        if slot < map.len() && map[slot] == 0 {
                            map[slot] = pos;
                        } else {
                            has_collision = true;
                            problems.push(TableProblem::Collision {
                                row,
                                pos,
                                n: colspan - w,
                            });
                        }
                        let col_w = colwidth.as_ref().and_then(|c| c.get(w).copied());
                        if let Some(col_w) = col_w.filter(|w| *w != 0.0)
                            && width > 0
                        {
                            let col = slot % width;
                            match &mut col_widths[col] {
                                Some((prev, count)) if *prev == col_w => *count += 1,
                                Some((prev, count)) if *count == 1 => {
                                    *prev = col_w;
                                    *count = 1;
                                }
                                Some(_) => {}
                                None => col_widths[col] = Some((col_w, 1)),
                            }
                        }
                    }
                }
                if !has_collision && width > 0 && cell_start < map.len() {
                    let left = cell_start % width;
                    let top = cell_start / width;
                    let right = (left + colspan).min(width);
                    let bottom = (top + rowspan).min(height);
                    if left < right && top < bottom {
                        rects.push((pos, Rect::new(left, top, right, bottom)));
                    }
                    if let Some(cw) = &colwidth {
                        for (j, &w_val) in cw.iter().enumerate() {
                            let col = (cell_start + j) % width;
                            if w_val > 0.0 && first_col_widths[col].is_none() {
                                first_col_widths[col] = Some(px(w_val as f32));
                            }
                        }
                    }
                }
                map_pos += colspan;
                pos += cell.node_size();
                i += 1;
            }
            let expected = (row + 1) * width;
            let mut missing = 0;
            while map_pos < expected {
                if map[map_pos] == 0 {
                    missing += 1;
                }
                map_pos += 1;
            }
            if missing > 0 {
                problems.push(TableProblem::Missing { row, n: missing });
            }
            pos += 1;
        }
        if width == 0 || height == 0 {
            problems.push(TableProblem::ZeroSized);
        }
        if has_collision {
            rects = scan_cells(&map, width, height);
            first_col_widths = scan_column_widths(&map, width, table);
        }
        let mut table_map = TableMap {
            width,
            height,
            map,
            problems,
            rects,
            col_widths: first_col_widths,
        };
        let bad_widths = col_widths
            .iter()
            .any(|w| w.is_some_and(|(_, count)| count < height));
        if bad_widths {
            table_map.find_bad_col_widths(&col_widths, table);
        }
        table_map
    }

    // prosemirror-tables' `findBadColWidths`: the cells whose `colwidth`
    // disagrees with their columns' widths.
    fn find_bad_col_widths(&mut self, col_widths: &[Option<(f64, usize)>], table: &Node) {
        let mut seen = FxHashSet::default();
        let mut found = Vec::new();
        for i in 0..self.map.len() {
            let pos = self.map[i];
            // 0 is an empty slot: there is no cell to give a width.
            if pos == 0 || !seen.insert(pos) {
                continue;
            }
            let Some(node) = table.node_at(pos) else {
                continue;
            };
            let span = colspan(&node);
            let current = colwidth(&node);
            let mut updated: Option<Vec<f64>> = None;
            for j in 0..span {
                let col = (i + j) % self.width;
                let Some((width, _)) = col_widths[col] else {
                    continue;
                };
                if current.as_ref().and_then(|c| c.get(j)) != Some(&width) {
                    // A cell can have fewer widths than columns.
                    updated.get_or_insert_with(|| {
                        let mut widths = current.clone().unwrap_or_default();
                        widths.resize(widths.len().max(span), 0.0);
                        widths
                    })[j] = width;
                }
            }
            if let Some(updated) = updated {
                found.push(TableProblem::ColwidthMismatch {
                    pos,
                    colwidth: updated.into_iter().map(|w| px(w as f32)).collect(),
                });
            }
        }
        // First, as prosemirror-tables puts them.
        found.append(&mut self.problems);
        self.problems = found;
    }

    /// The rectangle the cell at `pos` covers.
    ///
    /// # Panics
    ///
    /// When no cell of the table is at `pos`.
    pub fn find_cell(&self, pos: usize) -> Rect {
        self.try_find_cell(pos)
            .unwrap_or_else(|| panic!("no cell with offset {pos} found"))
    }

    /// The rectangle the cell at `pos` covers, if a cell is there.
    pub fn try_find_cell(&self, pos: usize) -> Option<Rect> {
        if pos == 0 {
            return self.try_find_cell_scan(0);
        }
        self.rects
            .binary_search_by_key(&pos, |&(p, _)| p)
            .ok()
            .map(|i| self.rects[i].1)
    }

    fn try_find_cell_scan(&self, pos: usize) -> Option<Rect> {
        let i = self.map.iter().position(|&p| p == pos)?;
        let left = i % self.width;
        let top = i / self.width;
        let mut right = left + 1;
        let mut bottom = top + 1;
        while right < self.width && self.map[i + (right - left)] == pos {
            right += 1;
        }
        while bottom < self.height && self.map[i + self.width * (bottom - top)] == pos {
            bottom += 1;
        }
        Some(Rect::new(left, top, right, bottom))
    }

    /// The first column the cell at `pos` covers.
    ///
    /// # Panics
    ///
    /// When no cell of the table is at `pos`.
    pub fn col_count(&self, pos: usize) -> usize {
        self.find_cell(pos).left
    }

    /// The cell next to the cell at `pos` along `axis` toward `dir`
    /// (negative: left or up), none at the table's edge.
    pub fn next_cell(&self, pos: usize, axis: Axis, dir: i32) -> Option<usize> {
        let Rect {
            left,
            top,
            right,
            bottom,
        } = self.try_find_cell(pos)?;
        match axis {
            Axis::Horizontal => {
                if (dir < 0 && left == 0) || (dir >= 0 && right == self.width) {
                    return None;
                }
                let col = if dir < 0 { left - 1 } else { right };
                Some(self.map[top * self.width + col])
            }
            Axis::Vertical => {
                if (dir < 0 && top == 0) || (dir >= 0 && bottom == self.height) {
                    return None;
                }
                let row = if dir < 0 { top - 1 } else { bottom };
                Some(self.map[left + self.width * row])
            }
        }
    }

    /// The smallest rectangle covering the cells at `a` and `b`. Cells
    /// spanning out of it are not taken into account (see
    /// [`TableMap::cells_in_rect`]).
    pub fn rect_between(&self, a: usize, b: usize) -> Rect {
        let a = self.find_cell(a);
        let b = self.find_cell(b);
        Rect::new(
            a.left.min(b.left),
            a.top.min(b.top),
            a.right.max(b.right),
            a.bottom.max(b.bottom),
        )
    }

    /// The positions of the cells whose top left corner is in `rect`, in
    /// reading order.
    pub fn cells_in_rect(&self, rect: Rect) -> Vec<usize> {
        let mut result = Vec::new();
        let mut seen = FxHashSet::default();
        for row in rect.top..rect.bottom {
            for col in rect.left..rect.right {
                let index = row * self.width + col;
                let pos = self.map[index];
                if !seen.insert(pos) {
                    continue;
                }
                if (col == rect.left && col > 0 && self.map[index - 1] == pos)
                    || (row == rect.top && row > 0 && self.map[index - self.width] == pos)
                {
                    continue;
                }
                result.push(pos);
            }
        }
        result
    }

    /// Where a cell starting at `row` and `col` would go in `table`
    /// (this map's table): before the first cell of the row from that
    /// column on, or at the row's end.
    pub fn position_at(&self, row: usize, col: usize, table: &Node) -> usize {
        let mut row_start = 0;
        for i in 0..table.child_count() {
            let row_end = row_start + table.child(i).node_size();
            if i == row {
                let mut index = col + row * self.width;
                let row_end_index = (row + 1) * self.width;
                // Past the cells of earlier rows spanning into this one.
                while index < row_end_index && self.map[index] < row_start {
                    index += 1;
                }
                return if index >= row_end_index {
                    row_end - 1
                } else {
                    self.map[index]
                };
            }
            row_start = row_end;
        }
        row_start
    }

    /// Every cell with the rectangle it covers, in document order: what a
    /// view lays a table's grid out with.
    pub fn cells(&self) -> Vec<(usize, Rect)> {
        self.rects.clone()
    }

    /// Borrowed view of [`Self::cells`], sorted by cell offset.
    pub(crate) fn cells_slice(&self) -> &[(usize, Rect)] {
        &self.rects
    }
}

fn scan_cells(map: &[usize], width: usize, height: usize) -> Vec<(usize, Rect)> {
    let mut cells: Vec<(usize, Rect)> = Vec::new();
    let mut seen = FxHashSet::default();
    for (i, &pos) in map.iter().enumerate() {
        if pos == 0 || !seen.insert(pos) {
            continue;
        }
        let (left, top) = (i % width, i / width);
        let mut right = left + 1;
        let mut bottom = top + 1;
        while right < width && map[i + (right - left)] == pos {
            right += 1;
        }
        while bottom < height && map[i + width * (bottom - top)] == pos {
            bottom += 1;
        }
        cells.push((pos, Rect::new(left, top, right, bottom)));
    }
    if !cells.windows(2).all(|w| w[0].0 < w[1].0) {
        crate::sort::sort_by_key(&mut cells, |(pos, _)| *pos);
    }
    cells
}

fn scan_column_widths(map: &[usize], width: usize, table: &Node) -> Vec<Option<Points>> {
    let mut widths: Vec<Option<Points>> = vec![None; width];
    let mut seen = FxHashSet::default();
    for (i, &pos) in map.iter().enumerate() {
        if pos == 0 || !seen.insert(pos) {
            continue;
        }
        let Some(cell) = table.node_at(pos) else {
            continue;
        };
        let Some(colwidth) = cell.attrs().get("colwidth").and_then(Value::as_array) else {
            continue;
        };
        for (j, value) in colwidth.iter().enumerate() {
            let w = value.as_f64().unwrap_or(0.0);
            let col = (i + j) % width.max(1);
            if w > 0.0 && col < widths.len() && widths[col].is_none() {
                widths[col] = Some(px(w as f32));
            }
        }
    }
    widths
}

/// A direction of movement in a table.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Axis {
    /// Along a row.
    #[default]
    Horizontal,
    /// Along a column.
    Vertical,
}

// The table's width: the widest row, counting cells of earlier rows that
// span into it (prosemirror-tables' `findWidth`).
fn find_width(table: &Node) -> usize {
    let mut width: Option<usize> = None;
    let mut has_rowspan = false;
    for row in 0..table.child_count() {
        let row_node = table.child(row);
        let mut row_width: usize = 0;
        if has_rowspan {
            for j in 0..row {
                let prev = table.child(j);
                for i in 0..prev.child_count() {
                    let cell = prev.child(i);
                    if j + rowspan(cell) > row {
                        row_width = row_width.saturating_add(colspan(cell));
                    }
                }
            }
        }
        for i in 0..row_node.child_count() {
            let cell = row_node.child(i);
            row_width = row_width.saturating_add(colspan(cell));
            if rowspan(cell) > 1 {
                has_rowspan = true;
            }
        }
        width = Some(width.map_or(row_width, |w| w.max(row_width)));
    }
    width.unwrap_or(0)
}

// HTML's bounds for `colspan` and `rowspan`: a larger value counts as
// the bound, as browsers read it. Documents can come from untrusted JSON,
// where a span like 1e300 would otherwise size the grid.
pub(crate) const MAX_COLSPAN: usize = 1000;
const MAX_ROWSPAN: usize = 65534;

/// A cell's `colspan` (1 when missing or invalid, at most 1000 as in
/// HTML).
pub fn colspan(cell: &Node) -> usize {
    span_attr(cell, "colspan", MAX_COLSPAN)
}

/// A cell's `rowspan` (1 when missing or invalid, at most 65534 as in
/// HTML).
pub fn rowspan(cell: &Node) -> usize {
    span_attr(cell, "rowspan", MAX_ROWSPAN)
}

fn span_attr(cell: &Node, name: &str, max: usize) -> usize {
    cell.attrs()
        .get(name)
        .and_then(Value::as_f64)
        .filter(|n| *n >= 1.0)
        .map_or(1, |n| n.min(max as f64) as usize)
}

/// A cell's `colwidth`: a width per column it spans (0 for none), or
/// none.
pub(crate) fn colwidth(cell: &Node) -> Option<Vec<f64>> {
    let items = cell.attrs().get("colwidth")?.as_array()?;
    Some(items.iter().map(|w| w.as_f64().unwrap_or(0.0)).collect())
}

/// A width as JSON: whole numbers as integers, as JS writes them.
pub(crate) fn width_json(width: f64) -> Value {
    if width.fract() == 0.0 && width.abs() < 1e15 {
        Value::from(width as i64)
    } else {
        Value::from(width)
    }
}

/// The widths of `table`'s columns from a precomputed `map`.
pub(crate) fn column_widths_in(map: &TableMap, _table: &Node) -> Vec<Option<Points>> {
    map.col_widths.clone()
}

/// The widths of `table`'s columns as its cells' `colwidth`s give them
/// (the width most cells of a column agree on), none for a column no
/// cell gives a width.
pub fn column_widths(table: &Node) -> Vec<Option<Points>> {
    column_widths_in(&TableMap::get(table), table)
}

/// Whether `node` is a table (its type's `tableRole` is `table`).
pub fn is_table(node: &Node) -> bool {
    table_role(node.ty()) == Some(TableRole::Table)
}

#[cfg(test)]
mod tests {
    use super::{super::test_util::*, *};
    use crate::rich_editor::{
        model::{Attrs, Fragment},
        state::{EditorState, EditorStateConfig},
    };

    fn cell(colspan: Value, rowspan: Value) -> Node {
        let mut attrs = Attrs::new();
        attrs.insert("colspan".into(), colspan);
        attrs.insert("rowspan".into(), rowspan);
        schema()
            .node(
                "tableCell",
                Some(attrs),
                Fragment::from(vec![p("")]),
                vec![],
            )
            .unwrap()
    }

    #[test]
    fn extreme_spans_are_clamped_to_html_bounds() {
        let huge = cell(Value::from(1e300), Value::from(1e300));
        assert_eq!((colspan(&huge), rowspan(&huge)), (1000, 65534));
        let past = cell(Value::from(u64::MAX), Value::from(70000));
        assert_eq!((colspan(&past), rowspan(&past)), (1000, 65534));
        let low = cell(Value::from(-5), Value::from(0.5));
        assert_eq!((colspan(&low), rowspan(&low)), (1, 1));

        let map = TableMap::compute(&table(vec![tr(vec![huge])]));
        assert_eq!((map.width, map.height, map.map.len()), (1000, 1, 1000));
        assert_eq!(
            map.problems,
            vec![TableProblem::OverlongRowspan { pos: 1, n: 65533 }]
        );
    }

    #[test]
    fn a_grid_past_the_slot_cap_maps_empty() {
        // 1100 cells of 1000 columns each: 1.1 million slots.
        let wide = table(vec![tr((0..1100)
            .map(|_| cell(Value::from(1e300), Value::from(1)))
            .collect())]);
        let map = TableMap::compute(&wide);
        assert_eq!((map.width, map.height), (0, 0));
        assert!(map.map.is_empty());
        assert_eq!(map.problems, vec![TableProblem::TooLarge]);
        assert!(map.cells().is_empty());
        assert!(column_widths(&wide).is_empty());

        // Nothing to repair: the table is kept.
        let config = EditorStateConfig::new(schema()).doc(doc(vec![wide]));
        let state = EditorState::create(config).unwrap();
        assert!(super::super::fix_tables(&state, None).is_none());
    }

    #[test]
    fn a_cell_with_fewer_widths_than_columns_is_reported_whole() {
        let mut attrs = Attrs::new();
        attrs.insert("colspan".into(), Value::from(2));
        attrs.insert("colwidth".into(), serde_json::json!([100]));
        let short = schema()
            .node(
                "tableCell",
                Some(attrs.clone()),
                Fragment::from(vec![p("a")]),
                vec![],
            )
            .unwrap();
        attrs.insert("colspan".into(), Value::from(1));
        attrs.insert("colwidth".into(), serde_json::json!([200]));
        let second = schema()
            .node(
                "tableCell",
                Some(attrs),
                Fragment::from(vec![p("c")]),
                vec![],
            )
            .unwrap();
        // The last row misses a cell: its empty slot has no width to fix.
        let t = table(vec![
            tr(vec![short]),
            tr(vec![td("b"), second]),
            tr(vec![td("d")]),
        ]);
        let problems = TableMap::compute(&t).problems;
        assert!(
            problems.contains(&TableProblem::ColwidthMismatch {
                pos: 1,
                colwidth: vec![px(100.0), px(200.0)],
            }),
            "{problems:?}"
        );
        assert!(
            !problems
                .iter()
                .any(|p| matches!(p, TableProblem::ColwidthMismatch { pos: 0, .. })),
            "{problems:?}"
        );
    }

    #[test]
    #[ignore = "a benchmark"]
    fn bench_table_map_hot_paths() {
        use std::{hint::black_box, time::Instant};

        use super::super::CellSelection;

        let (rows, cols) = (128, 8);
        let t = table(
            (0..rows)
                .map(|r| tr((0..cols).map(|c| td(&format!("r{r}c{c}"))).collect()))
                .collect(),
        );
        let d = doc(vec![t]);
        let tbl = d.child(0).clone();
        let map = TableMap::compute(&tbl);
        let positions: Vec<usize> = map.cells().into_iter().map(|(p, _)| p).collect();

        let rounds = 50u32;
        let time = |f: &mut dyn FnMut()| -> f64 {
            let start = Instant::now();
            for _ in 0..rounds {
                f();
            }
            start.elapsed().as_secs_f64() * 1e6 / f64::from(rounds)
        };

        let compute_us = time(&mut || {
            black_box(TableMap::compute(&tbl));
        });
        let find_all_us = time(&mut || {
            for &p in &positions {
                black_box(map.try_find_cell(p));
            }
        });
        let col_count_all_us = time(&mut || {
            for &p in &positions {
                black_box(map.col_count(p));
            }
        });
        let cells_us = time(&mut || {
            black_box(map.cells());
        });
        let widths_us = time(&mut || {
            black_box(column_widths_in(&map, &tbl));
        });
        let sel = CellSelection::create(&d, 1 + positions[0], Some(1 + *positions.last().unwrap()))
            .unwrap();
        let cs = sel.as_custom::<CellSelection>().unwrap();
        let copy_us = time(&mut || {
            black_box(cs.cells_content());
        });

        eprintln!(
            "TableMap 128x8 (1024 cells): compute={compute_us:.1}us try_find_cell*1024={find_all_us:.1}us col_count*1024={col_count_all_us:.1}us cells={cells_us:.1}us column_widths_in={widths_us:.1}us cells_content={copy_us:.1}us"
        );
    }

    #[test]
    fn cached_rects_and_col_widths_match_linear_scan_including_spans_and_collisions() {
        let cell_with = |cs: usize, rs: usize, cw: Option<Vec<f64>>| {
            let mut attrs = Attrs::new();
            attrs.insert("colspan".into(), Value::from(cs as u64));
            attrs.insert("rowspan".into(), Value::from(rs as u64));
            if let Some(cw) = cw {
                attrs.insert(
                    "colwidth".into(),
                    Value::Array(cw.into_iter().map(Value::from).collect()),
                );
            }
            schema()
                .node(
                    "tableCell",
                    Some(attrs),
                    Fragment::from(vec![p("x")]),
                    vec![],
                )
                .unwrap()
        };

        // Valid table with colspan, rowspan, and colwidths.
        let valid = table(vec![
            tr(vec![
                cell_with(2, 1, Some(vec![100.0, 150.0])),
                cell_with(1, 2, Some(vec![200.0])),
            ]),
            tr(vec![
                cell_with(1, 1, Some(vec![100.0])),
                cell_with(1, 1, None),
            ]),
        ]);
        // Malformed table with collision and overlong rowspan.
        let colliding = table(vec![
            tr(vec![
                cell_with(1, 3, Some(vec![80.0])),
                cell_with(1, 1, None),
            ]),
            tr(vec![
                cell_with(2, 1, Some(vec![90.0, 120.0])),
                cell_with(1, 1, None),
            ]),
        ]);

        for tbl in [valid, colliding] {
            let map = TableMap::compute(&tbl);
            assert_eq!(map.cells(), scan_cells(&map.map, map.width, map.height));
            assert_eq!(
                column_widths_in(&map, &tbl),
                scan_column_widths(&map.map, map.width, &tbl)
            );
            for (pos, rect) in map.cells() {
                assert_eq!(map.try_find_cell(pos), Some(rect));
                assert_eq!(map.try_find_cell(pos), map.try_find_cell_scan(pos));
                assert_eq!(map.col_count(pos), rect.left);
            }
            assert_eq!(map.try_find_cell(999_999), None);
        }
    }
}
