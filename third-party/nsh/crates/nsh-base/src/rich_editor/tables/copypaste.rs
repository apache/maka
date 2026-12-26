//! Pasting cells into tables, after prosemirror-tables' `copypaste.ts`
//! and the `handlePaste` of its `input.ts`: a paste whose content is cells
//! (copied from a cell selection, or a whole table) goes into the table
//! cell by cell from the cell the caret is in (overwriting, the table
//! growing to fit), or fills a cell selection (repeated or cut to it);
//! other content pasted over a cell selection goes into each of its cells.
//!
//! Ported from prosemirror-tables (MIT, © Marijn Haverbeke and others).

use serde_json::Value;

use super::{
    CellSelection, TableRole,
    map::{Rect, TableMap, colspan, rowspan},
    table_node_types, table_role,
    util::{is_in_table, remove_col_span, selection_cell},
};
use crate::rich_editor::{
    model::{Attrs, Fragment, Node, NodeType, Schema, Slice},
    state::{EditorState, Transaction},
    transform::Transform,
};

/// Cells to paste: `height` rows of cells `width` columns wide.
#[derive(Debug, Clone)]
pub(crate) struct Area {
    /// The columns.
    pub(crate) width: usize,
    /// The rows.
    pub(crate) height: usize,
    /// Each row's cells.
    pub(crate) rows: Vec<Fragment>,
}

/// `slice` as a node of `ty` (prosemirror-tables' `fitSlice`).
fn fit_slice(ty: &NodeType, slice: Slice) -> Option<Node> {
    let node = ty.create_and_fill(None, Fragment::empty(), vec![])?;
    let size = node.content().size();
    let mut tr = Transform::new(node);
    tr.replace(0, size, slice).ok()?;
    Some(tr.doc().clone())
}

/// The cells `slice` holds (prosemirror-tables' `pastedCells`): rows or
/// cells, or a table of them; none for any other content.
pub(crate) fn pasted_cells(slice: &Slice) -> Option<Area> {
    if slice.content.size() == 0 {
        return None;
    }
    let mut content = slice.content.clone();
    let (mut open_start, mut open_end) = (slice.open_start, slice.open_end);
    while content.child_count() == 1
        && ((open_start > 0 && open_end > 0)
            || table_role(content.child(0).ty()) == Some(TableRole::Table))
    {
        open_start = open_start.saturating_sub(1);
        open_end = open_end.saturating_sub(1);
        content = content.child(0).content().clone();
    }
    if content.child_count() == 0 {
        return None;
    }
    let first = content.child(0).clone();
    let schema = first.ty().schema();
    let types = table_node_types(schema)?;
    let mut rows = Vec::new();
    match table_role(first.ty()) {
        Some(TableRole::Row) => {
            let n = content.child_count();
            for i in 0..n {
                let mut cells = content.child(i).content().clone();
                let left = if i > 0 {
                    0
                } else {
                    open_start.saturating_sub(1)
                };
                let right = if i + 1 < n {
                    0
                } else {
                    open_end.saturating_sub(1)
                };
                if left > 0 || right > 0 {
                    cells = fit_slice(&types.row, Slice::new(cells, left, right))?
                        .content()
                        .clone();
                }
                rows.push(cells);
            }
        }
        Some(TableRole::Cell | TableRole::HeaderCell) => {
            rows.push(if open_start > 0 || open_end > 0 {
                fit_slice(&types.row, Slice::new(content, open_start, open_end))?
                    .content()
                    .clone()
            } else {
                content
            });
        }
        _ => return None,
    }
    ensure_rectangular(schema, rows)
}

/// The most rows a pasted cell's `rowspan` adds below the pasted ones. Each
/// row is a step of the paste, and HTML allows a cell 65534 rows.
const MAX_ROWS_ADDED: usize = 1000;

/// Pads short rows with empty cells (prosemirror-tables'
/// `ensureRectangular`); none when the spans make more slots than a table's
/// map holds, or too many rows.
fn ensure_rectangular(schema: &Schema, mut rows: Vec<Fragment>) -> Option<Area> {
    let mut widths: Vec<usize> = Vec::new();
    let mut slots = 0;
    for (i, row) in rows.iter().enumerate() {
        for j in (0..row.child_count()).rev() {
            let cell = row.child(j);
            slots += colspan(cell) * rowspan(cell);
            let bottom = i + rowspan(cell);
            // Before the loop below, which the spans alone make long.
            if slots > TableMap::MAX_SLOTS || bottom > rows.len() + MAX_ROWS_ADDED {
                return None;
            }
            if widths.len() < bottom {
                widths.resize(bottom, 0);
            }
            for width in &mut widths[i..bottom] {
                *width += colspan(cell);
            }
        }
    }
    let width = widths.iter().copied().max().unwrap_or(0);
    if !TableMap::fits(width, widths.len().max(rows.len())) {
        return None;
    }
    let types = table_node_types(schema)?;
    for (r, w) in widths.iter().enumerate() {
        if r >= rows.len() {
            rows.push(Fragment::empty());
        }
        if *w < width {
            let empty = types
                .cell
                .create_and_fill(None, Fragment::empty(), vec![])?;
            let cells = Fragment::from(vec![empty; width - w]);
            rows[r] = rows[r].append(&cells);
        }
    }
    Some(Area {
        height: rows.len(),
        width,
        rows,
    })
}

fn with_attrs(cell: &Node, attrs: Attrs) -> Node {
    cell.ty()
        .create(Some(attrs), cell.content().clone(), vec![])
        .unwrap_or_else(|_| cell.clone())
}

/// `area` repeated or cut to `new_width` by `new_height` (prosemirror-tables'
/// `clipCells`).
pub(crate) fn clip_cells(area: Area, new_width: usize, new_height: usize) -> Area {
    let Area {
        mut width,
        mut height,
        mut rows,
    } = area;
    if width != new_width {
        let mut added: Vec<usize> = vec![0; rows.len()];
        let mut new_rows = Vec::new();
        for (row, frag) in rows.iter().enumerate() {
            let mut cells = Vec::new();
            if frag.child_count() > 0 {
                let mut col = added.get(row).copied().unwrap_or(0);
                let mut i = 0;
                while col < new_width {
                    let mut cell = frag.child(i % frag.child_count()).clone();
                    let span = colspan(&cell);
                    if col + span > new_width {
                        let attrs =
                            remove_col_span(cell.attrs(), new_width - col, col + span - new_width);
                        cell = with_attrs(&cell, attrs);
                    }
                    let span = colspan(&cell);
                    col += span;
                    for j in 1..rowspan(&cell) {
                        if let Some(a) = added.get_mut(row + j) {
                            *a += span;
                        }
                    }
                    cells.push(cell);
                    i += 1;
                }
            }
            new_rows.push(Fragment::from(cells));
        }
        rows = new_rows;
        width = new_width;
    }
    if height != new_height && height > 0 {
        let mut new_rows = Vec::new();
        for row in 0..new_height {
            let source = &rows[row % height];
            let mut cells = Vec::new();
            for j in 0..source.child_count() {
                let mut cell = source.child(j).clone();
                let span = rowspan(&cell);
                if row + span > new_height {
                    let mut attrs = cell.attrs().clone();
                    attrs.insert("rowspan".into(), Value::from(new_height - row));
                    cell = with_attrs(&cell, attrs);
                }
                cells.push(cell);
            }
            new_rows.push(Fragment::from(cells));
        }
        rows = new_rows;
        height = new_height;
    }
    Area {
        width,
        height,
        rows,
    }
}

fn mapped(tr: &Transaction, map_from: usize, pos: usize) -> usize {
    tr.mapping.slice_from_ref(map_from).map(pos, 1)
}

fn empty_of(ty: &NodeType) -> Option<Node> {
    ty.create_and_fill(None, Fragment::empty(), vec![])
}

/// Adds columns and rows until the table is `width` by `height`
/// (prosemirror-tables' `growTable`); whether it did.
fn grow_table(
    tr: &mut Transaction,
    map: &TableMap,
    table: &Node,
    start: usize,
    width: usize,
    height: usize,
    map_from: usize,
) -> bool {
    let Some(types) = table_node_types(table.ty().schema()) else {
        return false;
    };
    let (Some(empty), Some(empty_head)) = (empty_of(&types.cell), empty_of(&types.header_cell))
    else {
        return false;
    };
    let mut grew = false;
    if width > map.width {
        let mut row_end = 0;
        for row in 0..map.height {
            let row_node = table.child(row);
            row_end += row_node.node_size();
            let head = row_node
                .content()
                .last_child()
                .is_some_and(|c| c.ty().name() == types.header_cell.name());
            let add = if head { &empty_head } else { &empty };
            let cells = Fragment::from(vec![add.clone(); width - map.width]);
            let at = mapped(tr, map_from, row_end - 1 + start);
            grew |= tr.insert(at, cells).is_ok();
        }
    }
    if height > map.height {
        let last = (map.height - 1) * map.width;
        let cells: Vec<Node> = (0..map.width.max(width))
            .map(|i| {
                let header = i < map.width
                    && table
                        .node_at(map.map[last + i])
                        .is_some_and(|c| c.ty().name() == types.header_cell.name());
                if header {
                    empty_head.clone()
                } else {
                    empty.clone()
                }
            })
            .collect();
        if let Ok(empty_row) = types.row.create(None, Fragment::from(cells), vec![]) {
            let rows = Fragment::from(vec![empty_row; height - map.height]);
            let at = mapped(tr, map_from, start + table.node_size() - 2);
            grew |= tr.insert(at, rows).is_ok();
        }
    }
    grew
}

/// Splits the cells spanning across the line above row `top`, columns
/// `left..right` (prosemirror-tables' `isolateHorizontal`).
#[allow(clippy::too_many_arguments)]
fn isolate_horizontal(
    tr: &mut Transaction,
    map: &TableMap,
    table: &Node,
    start: usize,
    left: usize,
    right: usize,
    top: usize,
    map_from: usize,
) -> bool {
    if top == 0 || top >= map.height {
        return false;
    }
    let mut found = false;
    let mut col = left;
    while col < right.min(map.width) {
        let index = top * map.width + col;
        let pos = map.map[index];
        if map.map[index - map.width] == pos
            && let Some(cell) = table.node_at(pos)
        {
            found = true;
            let rect = map.find_cell(pos);
            let mut above = cell.attrs().clone();
            above.insert("rowspan".into(), Value::from(top - rect.top));
            let at = mapped(tr, map_from, pos + start);
            let _ = tr.set_node_markup(at, None, Some(above), None);
            let mut below = cell.attrs().clone();
            below.insert(
                "rowspan".into(),
                Value::from(rect.top + rowspan(&cell) - top),
            );
            if let Some(rest) = cell
                .ty()
                .create_and_fill(Some(below), Fragment::empty(), vec![])
            {
                let at = mapped(tr, map_from, map.position_at(top, rect.left, table) + start);
                let _ = tr.insert(at, Fragment::from(vec![rest]));
            }
            col += colspan(&cell);
        } else {
            col += 1;
        }
    }
    found
}

/// Splits the cells spanning across the line left of column `left`,
/// rows `top..bottom` (prosemirror-tables' `isolateVertical`).
#[allow(clippy::too_many_arguments)]
fn isolate_vertical(
    tr: &mut Transaction,
    map: &TableMap,
    table: &Node,
    start: usize,
    top: usize,
    bottom: usize,
    left: usize,
    map_from: usize,
) -> bool {
    if left == 0 || left >= map.width {
        return false;
    }
    let mut found = false;
    let mut row = top;
    while row < bottom.min(map.height) {
        let index = row * map.width + left;
        let pos = map.map[index];
        if map.map[index - 1] == pos
            && let Some(cell) = table.node_at(pos)
        {
            found = true;
            let cell_left = map.col_count(pos);
            let at = mapped(tr, map_from, pos + start);
            let span = colspan(&cell);
            let right_part =
                remove_col_span(cell.attrs(), left - cell_left, span - (left - cell_left));
            let _ = tr.set_node_markup(at, None, Some(right_part), None);
            let left_part = remove_col_span(cell.attrs(), 0, left - cell_left);
            if let Some(rest) =
                cell.ty()
                    .create_and_fill(Some(left_part), Fragment::empty(), vec![])
            {
                let _ = tr.insert(at + cell.node_size(), Fragment::from(vec![rest]));
            }
            row += rowspan(&cell);
        } else {
            row += 1;
        }
    }
    found
}

/// Puts `cells` into the table starting at `table_start`, its top left
/// cell at `rect`'s, the table growing to fit, and selects them
/// (prosemirror-tables' `insertCells`); none when the table would grow past
/// what its map holds.
pub(crate) fn insert_cells(
    state: &EditorState,
    table_start: usize,
    rect: Rect,
    cells: &Area,
) -> Option<Transaction> {
    let table_of = |doc: &Node| doc.node_at(table_start.checked_sub(1)?);
    let mut table = table_of(state.doc())?;
    let mut map = TableMap::get(&table);
    let (top, left) = (rect.top, rect.left);
    let (right, bottom) = (left + cells.width, top + cells.height);
    if !TableMap::fits(right.max(map.width), bottom.max(map.height)) {
        return None;
    }
    let mut tr = state.tr();
    let mut map_from = 0;
    macro_rules! recomp {
        () => {{
            table = table_of(tr.doc())?;
            map = TableMap::get(&table);
            // Spans past the table's end can make the grown one wider than
            // counted: too large, it has no slots to paste into.
            if right > map.width || bottom > map.height {
                return None;
            }
            map_from = tr.mapping.maps.len();
        }};
    }
    if grow_table(&mut tr, &map, &table, table_start, right, bottom, map_from) {
        recomp!();
    }
    if isolate_horizontal(
        &mut tr,
        &map,
        &table,
        table_start,
        left,
        right,
        top,
        map_from,
    ) {
        recomp!();
    }
    if isolate_horizontal(
        &mut tr,
        &map,
        &table,
        table_start,
        left,
        right,
        bottom,
        map_from,
    ) {
        recomp!();
    }
    if isolate_vertical(
        &mut tr,
        &map,
        &table,
        table_start,
        top,
        bottom,
        left,
        map_from,
    ) {
        recomp!();
    }
    if isolate_vertical(
        &mut tr,
        &map,
        &table,
        table_start,
        top,
        bottom,
        right,
        map_from,
    ) {
        recomp!();
    }
    for row in top..bottom {
        let from = mapped(
            &tr,
            map_from,
            map.position_at(row, left, &table) + table_start,
        );
        let to = mapped(
            &tr,
            map_from,
            map.position_at(row, right, &table) + table_start,
        );
        let _ = tr.replace(from, to, Slice::new(cells.rows[row - top].clone(), 0, 0));
    }
    table = table_of(tr.doc())?;
    map = TableMap::get(&table);
    let doc = tr.doc().clone();
    if cells.width > 0
        && cells.height > 0
        && let Some(&anchor_pos) = map.map.get(top * map.width + left)
        && let Some(&head_pos) = map.map.get((bottom - 1) * map.width + right - 1)
        && anchor_pos > 0
        && head_pos > 0
        && let (Ok(anchor), Ok(head)) = (
            doc.resolve(table_start + anchor_pos),
            doc.resolve(table_start + head_pos),
        )
        && let Some(selection) = CellSelection::new(anchor, head)
    {
        tr.set_selection(selection.into());
    }
    Some(tr)
}

/// A paste in a table (prosemirror-tables' `handlePaste`): over a cell
/// selection, the pasted cells (or the content, as one cell) fill it;
/// cells pasted with the caret in a cell go in from that cell. Anything
/// else is left to the default paste. A paste with nothing in it is too,
/// where prosemirror-tables empties the selected cells.
pub(crate) fn paste_in_table(state: &EditorState, slice: &Slice) -> Option<Transaction> {
    if slice.content.size() == 0 || !is_in_table(state) {
        return None;
    }
    let cells = pasted_cells(slice);
    if let Some(sel) = state.selection().as_custom::<CellSelection>() {
        let cells = match cells {
            Some(cells) => cells,
            None => {
                let types = table_node_types(state.schema())?;
                let cell = fit_slice(&types.cell, slice.clone())?;
                Area {
                    width: 1,
                    height: 1,
                    rows: vec![Fragment::from(vec![cell])],
                }
            }
        };
        let (_, start, rect) = sel.rect();
        let cells = clip_cells(cells, rect.right - rect.left, rect.bottom - rect.top);
        return insert_cells(state, start, rect, &cells);
    }
    let cells = cells?;
    let cell = selection_cell(state)?;
    // The cell points into its row; the table is the row's parent.
    let depth = cell.depth.checked_sub(1)?;
    let start = cell.start(depth);
    let table = cell.node(depth);
    let rect = TableMap::get(table).try_find_cell(cell.pos - start)?;
    insert_cells(state, start, rect, &cells)
}

#[cfg(test)]
mod tests {
    use super::{super::test_util::*, *};
    use crate::rich_editor::{
        formats::{DomParser, DomSerializer},
        state::TextSelection,
    };

    /// The cells from `from` to `to` copied as the editor copies them: to
    /// clipboard HTML and parsed back at `paste_at`'s position.
    fn copied(doc: &Node, from: &str, to: &str, paste_at: &EditorState) -> Slice {
        let selection =
            CellSelection::create(doc, cell_pos(doc, from), Some(cell_pos(doc, to))).unwrap();
        let schema = schema();
        let html =
            DomSerializer::from_schema(&schema).serialize_for_clipboard(&selection.content());
        DomParser::from_schema(&schema)
            .parse_from_clipboard(&html, paste_at.selection().resolved_from())
    }

    fn pasted(state: &EditorState, slice: &Slice) -> String {
        let tr = paste_in_table(state, slice).expect("pasted as cells");
        shape(&first_table(state.apply(tr).unwrap().doc()))
    }

    #[test]
    fn a_copied_row_pastes_from_the_caret_cell_not_after_it() {
        let d = doc(vec![grid(&[&["a", "b", "c"], &["", "", ""]])]);
        let state = at(d.clone(), in_cell(&d, ""));
        let slice = copied(&d, "a", "c", &state);
        assert_eq!(pasted(&state, &slice), "a|b|c/a|b|c");
    }

    #[test]
    fn pasted_cells_grow_the_table_to_fit() {
        let d = doc(vec![grid(&[&["a", "b"], &["c", "d"]])]);
        let state = at(d.clone(), in_cell(&d, "d"));
        let slice = copied(&d, "a", "d", &state);
        assert_eq!(pasted(&state, &slice), "a|b|/c|a|b/|c|d");
    }

    #[test]
    fn a_cell_selection_is_filled_by_repeating_the_cells() {
        let d = doc(vec![grid(&[&["a", "b", "c"], &["x", "y", "z"]])]);
        let selection =
            CellSelection::create(&d, cell_pos(&d, "x"), Some(cell_pos(&d, "z"))).unwrap();
        let state = state_with(d.clone(), selection, vec![]);
        let slice = copied(&d, "a", "a", &state);
        assert_eq!(pasted(&state, &slice), "a|b|c/a|a|a");
    }

    #[test]
    fn cells_past_the_slot_cap_paste_as_other_content() {
        let d = doc(vec![grid(&[&["x", "y"], &["z", "w"]])]);
        let caret = at(d.clone(), in_cell(&d, "w"));
        let all = CellSelection::create(&d, cell_pos(&d, "x"), Some(cell_pos(&d, "w"))).unwrap();
        let selected = state_with(d.clone(), all, vec![]);
        let slice =
            |cells: Vec<Node>| Slice::new(Fragment::from(vec![table(vec![tr(cells)])]), 0, 0);
        let wide = |rowspan| slice(vec![tds("a", 1, rowspan), tds("", 1000, 1)]);
        // 1500 × 1001 slots, 1001 × 2001, ten such columns 65534 rows tall,
        // one cell of as many rows.
        let square = vec![tds("a", 1, 1000), tds("", 1000, 1), tds("", 1000, 1)];
        let mut huge = vec![tds("a", 1, 65534)];
        huge.extend((0..10).map(|_| tds("", 1000, 1)));
        for over in [
            wide(1500),
            slice(square),
            slice(huge),
            slice(vec![tds("a", 1, 65534)]),
        ] {
            assert!(pasted_cells(&over).is_none());
            assert!(paste_in_table(&caret, &over).is_none());
            // Over selected cells, each holds what was pasted.
            let tr = paste_in_table(&selected, &over).expect("pasted into the cells");
            let after = first_table(selected.apply(tr).unwrap().doc());
            assert_eq!(after.child_count(), 2);
            assert!(TableMap::get(&after).problems.is_empty());
        }

        // The cells fit a map, the table grown for them does not.
        let tall = doc(vec![table(
            (0..1200)
                .map(|i| tr(vec![td(if i == 0 { "top" } else { "" })]))
                .collect(),
        )]);
        let state = at(tall.clone(), in_cell(&tall, "top"));
        assert!(pasted_cells(&wide(1)).is_some());
        assert!(paste_in_table(&state, &wide(1)).is_none());
    }

    #[test]
    fn text_outside_cells_pastes_as_usual() {
        let d = doc(vec![p("x"), grid(&[&["a"]])]);
        let state = at(d.clone(), in_cell(&d, "a"));
        let slice = Slice::new(Fragment::from(vec![schema().text("hi", vec![])]), 0, 0);
        assert!(paste_in_table(&state, &slice).is_none());
        let outside = state_with(d.clone(), TextSelection::create(&d, 1, None), vec![]);
        assert!(paste_in_table(&outside, &slice).is_none());
    }

    #[test]
    fn pasting_rowspan_table_into_smaller_selection_clips_and_undoes() {
        use crate::rich_editor::{
            extensions::history::{HistoryOptions, history, undo},
            tables::{TableEditingOptions, fix_tables_plugin, table_editing},
        };

        let source = doc(vec![table(vec![
            tr(vec![tds("L", 1, 3), td("r1")]),
            tr(vec![td("r2")]),
            tr(vec![td("r3")]),
        ])]);
        let target = doc(vec![grid(&[&["x", "y"], &["z", "w"]])]);
        let selection = CellSelection::create(
            &target,
            cell_pos(&target, "x"),
            Some(cell_pos(&target, "w")),
        )
        .unwrap();
        let editing = table_editing(TableEditingOptions::default());
        let state = state_with(
            target.clone(),
            selection,
            vec![
                history(HistoryOptions::default()),
                editing.clone(),
                fix_tables_plugin(),
            ],
        );

        // Nothing on the clipboard leaves the selected cells as they are.
        assert!(!editing.handle_paste(&state, &Slice::empty(), &mut |_| {
            panic!("an empty paste changes no cell")
        }));

        let slice = copied(&source, "L", "r3", &state);
        let mut pasted_tr = None;
        assert!(editing.handle_paste(&state, &slice, &mut |tr| pasted_tr = Some(tr)));
        let after_paste = state.apply(pasted_tr.expect("paste transaction")).unwrap();
        let pasted_table = first_table(after_paste.doc());
        assert_eq!(shape(&pasted_table), "L(1,2)|r1/r2");
        assert!(TableMap::get(&pasted_table).problems.is_empty());

        let sel = after_paste
            .selection()
            .as_custom::<CellSelection>()
            .expect("cell selection after paste");
        let sel_texts: Vec<String> = sel
            .cell_positions()
            .into_iter()
            .map(|pos| after_paste.doc().node_at(pos).unwrap().text_content())
            .collect();
        assert_eq!(sel_texts, vec!["L", "r1", "r2"]);

        let mut undo_tr = None;
        assert!(undo(&after_paste, Some(&mut |tr| undo_tr = Some(tr))));
        let after_undo = after_paste
            .apply(undo_tr.expect("undo transaction"))
            .unwrap();
        assert_eq!(shape(&first_table(after_undo.doc())), "x|y/z|w");
        assert_eq!(after_undo.doc(), &target);
    }

    #[test]
    fn clipping_rowspan_from_later_row_and_right_column_preserves_spans_and_selection() {
        // Non-zero starting row: rowspan clipped to new_height - row (3 - 1 = 2).
        let source = doc(vec![table(vec![
            tr(vec![td("a"), td("b")]),
            tr(vec![tds("m", 1, 3), td("c")]),
            tr(vec![td("d")]),
            tr(vec![td("e")]),
        ])]);
        let target = doc(vec![grid(&[&["1", "2"], &["3", "4"], &["5", "6"]])]);
        let selection = CellSelection::create(
            &target,
            cell_pos(&target, "1"),
            Some(cell_pos(&target, "6")),
        )
        .unwrap();
        let state = state_with(target, selection, vec![]);
        let slice = copied(&source, "a", "e", &state);
        let after_paste = state
            .apply(paste_in_table(&state, &slice).expect("pasted as cells"))
            .unwrap();
        let pasted_table = first_table(after_paste.doc());
        assert_eq!(shape(&pasted_table), "a|b/m(1,2)|c/d");
        assert!(TableMap::get(&pasted_table).problems.is_empty());

        // Right-column rowspan: bottom-right slot is covered by the cell starting in row 0.
        let source = doc(vec![table(vec![
            tr(vec![td("l1"), tds("R", 1, 3)]),
            tr(vec![td("l2")]),
            tr(vec![td("l3")]),
        ])]);
        let target = doc(vec![grid(&[&["x", "y"], &["z", "w"]])]);
        let selection = CellSelection::create(
            &target,
            cell_pos(&target, "x"),
            Some(cell_pos(&target, "w")),
        )
        .unwrap();
        let state = state_with(target, selection, vec![]);
        let slice = copied(&source, "R", "l3", &state);
        let after_paste = state
            .apply(paste_in_table(&state, &slice).expect("pasted as cells"))
            .unwrap();
        let pasted_table = first_table(after_paste.doc());
        assert_eq!(shape(&pasted_table), "l1|R(1,2)/l2");
        assert!(TableMap::get(&pasted_table).problems.is_empty());
        let sel = after_paste
            .selection()
            .as_custom::<CellSelection>()
            .expect("cell selection after paste");
        assert_eq!(sel.cell_positions().len(), 3);
    }

    #[test]
    fn clipping_colspan_trims_colwidth_to_new_width() {
        let mut attrs = Attrs::new();
        attrs.insert("colspan".into(), Value::from(3));
        attrs.insert("colwidth".into(), serde_json::json!([100, 150, 200]));
        let wide = schema()
            .node(
                "tableCell",
                Some(attrs),
                Fragment::from(vec![p("w")]),
                vec![],
            )
            .unwrap();
        let source = doc(vec![table(vec![tr(vec![wide])])]);
        let target = doc(vec![grid(&[&["a", "b", "c"]])]);
        let selection = CellSelection::create(
            &target,
            cell_pos(&target, "a"),
            Some(cell_pos(&target, "b")),
        )
        .unwrap();
        let state = state_with(target, selection, vec![]);
        let slice = copied(&source, "w", "w", &state);
        let after_paste = state
            .apply(paste_in_table(&state, &slice).expect("pasted as cells"))
            .unwrap();
        let pasted_table = first_table(after_paste.doc());
        assert!(TableMap::get(&pasted_table).problems.is_empty());
        let cell = pasted_table.child(0).child(0);
        assert_eq!(colspan(cell), 2);
        assert_eq!(cell.attrs()["colwidth"], serde_json::json!([100, 150]));
    }
}
