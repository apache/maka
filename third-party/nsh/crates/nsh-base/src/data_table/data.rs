//! [`DataTableRows`]: the rows of a table's `data`, read once from JS into
//! columns, so the table draws any cell without calling JS.
//!
//! A row is an object whose fields are the columns' `key`s, or an array
//! indexed by the columns' positions. Numbers, booleans and strings are
//! kept (a date as the milliseconds it is, a number); anything else is a
//! gap. A Rust app gives the same rows a column at a time, each of one
//! type ([`DataTableRows::new`], then [`DataTableRows::texts`],
//! [`DataTableRows::numbers`], [`DataTableRows::bools`]), as the core's
//! `Rows::from_columns` does.

use std::{
    cell::RefCell,
    hash::{Hash, Hasher},
    rc::Rc,
    sync::Arc,
};

use nsh_core::element::{
    CallbackHandle, JsHost, JsIn, JsKind, JsOwned, JsPrimitive, JsValue, PropError, SharedString,
    TsTypes,
};
use rustc_hash::{FxHashMap, FxHasher};

/// What a cell holds.
#[derive(Debug, Clone, Default)]
pub(crate) enum Cell {
    #[default]
    Empty,
    Number(f64),
    Bool(bool),
    Text(Arc<str>),
}

/// Numbers compare by their bits, as `hash_cell` hashes them: rows
/// holding the same NaN are equal, so a table given the same data again is
/// unchanged, and equal rows always hash alike.
impl PartialEq for Cell {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Cell::Empty, Cell::Empty) => true,
            (Cell::Number(a), Cell::Number(b)) => a.to_bits() == b.to_bits(),
            (Cell::Bool(a), Cell::Bool(b)) => a == b,
            (Cell::Text(a), Cell::Text(b)) => a == b,
            _ => false,
        }
    }
}

impl Cell {
    /// The text a cell shows: numbers without a trailing `.0`, booleans as
    /// words, a gap as nothing.
    pub(crate) fn text(&self) -> SharedString {
        match self {
            Cell::Empty => SharedString::default(),
            Cell::Number(n) => format_number(*n).into(),
            Cell::Bool(b) => if *b { "true" } else { "false" }.into(),
            Cell::Text(s) => SharedString::from(s.clone()),
        }
    }

    /// Whether it holds a rise (`Some(true)`) or a fall (`Some(false)`).
    pub(crate) fn sign(&self) -> Option<bool> {
        match self {
            Cell::Number(n) if *n > 0.0 => Some(true),
            Cell::Number(n) if *n < 0.0 => Some(false),
            Cell::Text(s) if s.starts_with('+') => Some(true),
            Cell::Text(s) if s.starts_with('-') || s.starts_with('\u{2212}') => Some(false),
            _ => None,
        }
    }

    /// The text for width measuring and export, without making a shared
    /// string.
    pub(crate) fn write_to(&self, out: &mut String) {
        match self {
            Cell::Empty => {}
            Cell::Number(n) => out.push_str(&format_number(*n)),
            Cell::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Cell::Text(s) => out.push_str(s),
        }
    }

    /// Writes one field of a tab-separated cell range.
    pub(crate) fn write_tsv(&self, out: &mut String) {
        if let Self::Text(text) = self
            && text.contains(['\t', '\r', '\n', '"'])
        {
            out.push('"');
            for ch in text.chars() {
                out.push(ch);
                if ch == '"' {
                    out.push('"');
                }
            }
            out.push('"');
        } else {
            self.write_to(out);
        }
    }
}

fn format_number(n: f64) -> String {
    if n.is_nan() {
        String::new()
    } else if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

/// The rows of a table: columns of cells by field name and by position.
#[derive(Debug, Clone, Default)]
pub struct DataTableRows {
    len: usize,
    /// Columns by the field of object rows they hold.
    named: Vec<Vec<Cell>>,
    names: FxHashMap<String, usize>,
    /// Columns by position of array rows.
    indexed: Vec<Vec<Cell>>,
}

impl DataTableRows {
    /// `len` rows with no fields yet: [`Self::texts`], [`Self::numbers`]
    /// and [`Self::bools`] give them their columns, by the columns' `key`s.
    pub fn new(len: usize) -> Self {
        Self {
            len,
            ..Default::default()
        }
    }

    /// The field `key` of the rows: `values` in order, a text each (the
    /// rows past them have none; values past the rows are left out).
    /// A text starting with `+` is a rise and one starting with `-` or `−`
    /// a fall, as from JS (the column's `positive_class` / `negative_class`).
    pub fn texts(mut self, key: &str, values: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        self.set_column(
            key,
            values.into_iter().map(|v| Cell::Text(v.as_ref().into())),
        );
        self
    }

    /// The field `key` of the rows: `values` in order, a number each,
    /// shown as JS shows numbers; a positive one is a rise and a negative
    /// one a fall (the column's `positive_class` / `negative_class`),
    /// `NaN` a gap.
    pub fn numbers(mut self, key: &str, values: impl IntoIterator<Item = f64>) -> Self {
        self.set_column(
            key,
            values.into_iter().map(|n| {
                if n.is_nan() {
                    Cell::Empty
                } else {
                    Cell::Number(n)
                }
            }),
        );
        self
    }

    /// The field `key` of the rows: `values` in order, shown as `true` or
    /// `false`.
    pub fn bools(mut self, key: &str, values: impl IntoIterator<Item = bool>) -> Self {
        self.set_column(key, values.into_iter().map(Cell::Bool));
        self
    }

    /// The column of field `key` made of `cells`, in place of what it held.
    fn set_column(&mut self, key: &str, cells: impl Iterator<Item = Cell>) {
        let len = self.len;
        let column = self.named_column(key);
        column.clear();
        column.extend(cells.take(len));
        column.resize(len, Cell::Empty);
    }

    /// How many rows there are.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The cell of `row` (0-based among the rows given) for a column named
    /// `key` that is at `position` among the columns.
    pub(crate) fn cell(&self, row: usize, key: &str, position: usize) -> &Cell {
        static EMPTY: Cell = Cell::Empty;
        // A named column can come from another row in a mix of objects and arrays.
        if !self.named.is_empty()
            && let Some(&c) = self.names.get(key)
            && let Some(cell) = self.named[c].get(row)
            && !matches!(cell, Cell::Empty)
        {
            return cell;
        }
        self.indexed
            .get(position)
            .and_then(|column| column.get(row))
            .unwrap_or(&EMPTY)
    }

    /// A hash of every field of `row` (0-based among the rows given): the
    /// same while none of them changes.
    pub(crate) fn row_hash(&self, row: usize) -> u64 {
        let mut h = FxHasher::default();
        for (key, &c) in &self.names {
            key.hash(&mut h);
            hash_cell(self.named[c].get(row), &mut h);
        }
        for column in &self.indexed {
            hash_cell(column.get(row), &mut h);
        }
        h.finish()
    }

    fn named_column(&mut self, key: &str) -> &mut Vec<Cell> {
        let at = match self.names.get(key) {
            Some(&at) => at,
            None => {
                self.named.push(vec![Cell::Empty; self.len]);
                self.names.insert(key.to_owned(), self.named.len() - 1);
                self.named.len() - 1
            }
        };
        &mut self.named[at]
    }

    fn indexed_column(&mut self, position: usize) -> &mut Vec<Cell> {
        while self.indexed.len() <= position {
            self.indexed.push(vec![Cell::Empty; self.len]);
        }
        &mut self.indexed[position]
    }

    /// Rows made of `rows`, each a list of cells by position.
    #[cfg(test)]
    pub(crate) fn from_arrays(rows: Vec<Vec<Cell>>) -> DataTableRows {
        let mut data = DataTableRows {
            len: rows.len(),
            ..Default::default()
        };
        for (r, row) in rows.into_iter().enumerate() {
            for (c, cell) in row.into_iter().enumerate() {
                data.indexed_column(c)[r] = cell;
            }
        }
        data
    }

    /// Rows made of `rows`, each a list of (field, cell).
    #[cfg(test)]
    pub(crate) fn from_objects(rows: Vec<Vec<(&str, Cell)>>) -> DataTableRows {
        let mut data = DataTableRows {
            len: rows.len(),
            ..Default::default()
        };
        for (r, row) in rows.into_iter().enumerate() {
            for (key, cell) in row {
                data.named_column(key)[r] = cell;
            }
        }
        data
    }
}

impl PartialEq for DataTableRows {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len
            && self.named == other.named
            && self.indexed == other.indexed
            && self.names == other.names
    }
}

fn hash_cell(cell: Option<&Cell>, h: &mut FxHasher) {
    match cell {
        None | Some(Cell::Empty) => 0u8.hash(h),
        Some(Cell::Number(n)) => (1u8, n.to_bits()).hash(h),
        Some(Cell::Bool(b)) => (2u8, b).hash(h),
        Some(Cell::Text(s)) => (3u8, s).hash(h),
    }
}

fn cell_of(value: JsPrimitive) -> Cell {
    match value {
        JsPrimitive::Number(n) | JsPrimitive::Date(n) => Cell::Number(n),
        JsPrimitive::Bool(b) => Cell::Bool(b),
        JsPrimitive::String(s) => Cell::Text(s.into()),
        _ => Cell::Empty,
    }
}

/// The cells of one JS row, as read: by position for an array row, by
/// field for an object row (gaps left out).
#[derive(Debug)]
enum RowCells {
    Array(Vec<(usize, Cell)>),
    Object(Vec<(String, Cell)>),
}

impl RowCells {
    fn read(row: JsIn<'_>) -> Result<Self, PropError> {
        // A row's cells are read in one call: a page of a wide table holds
        // thousands, and the browser crosses into JS per call.
        Ok(if row.kind() == JsKind::Array {
            RowCells::Array(
                row.primitives()?
                    .unwrap_or_default()
                    .into_iter()
                    .map(cell_of)
                    .enumerate()
                    .filter(|(_, c)| *c != Cell::Empty)
                    .collect(),
            )
        } else {
            RowCells::Object(
                row.primitive_entries()?
                    .into_iter()
                    .map(|(k, v)| (k, cell_of(v)))
                    .filter(|(_, c)| *c != Cell::Empty)
                    .collect(),
            )
        })
    }
}

impl DataTableRows {
    /// Puts `cells` in row `r`.
    fn put(&mut self, r: usize, cells: &RowCells) {
        match cells {
            RowCells::Array(cells) => {
                for (c, cell) in cells {
                    self.indexed_column(*c)[r] = cell.clone();
                }
            }
            RowCells::Object(cells) => {
                for (key, cell) in cells {
                    self.named_column(key)[r] = cell.clone();
                }
            }
        }
    }
}

/// Tables with more rows than this read every row each time: keeping a JS
/// row alive per row costs more than it saves there.
const CACHED_ROWS_MAX: usize = 20_000;
/// How many reads of any table's `data` a row stays cached without being
/// given again: a few, so tables updating in turn keep theirs.
const CACHED_READS: u64 = 4;

/// Rows read lately by the JS object they came from: a table given a new
/// array where most rows are the same objects (`next[i] = {...row}` on a
/// copy) reads only the new ones, as lists compare rows by identity
/// (`===`). A row changed in place is not read again: give it as a new
/// object.
#[derive(Default)]
struct RowCache {
    rows: rustc_hash::FxHashMap<[u64; 2], CachedRow>,
    generation: u64,
}

struct CachedRow {
    /// Keeps the row object alive, so its value names it alone.
    keep: Rc<dyn CallbackHandle>,
    cells: Rc<RowCells>,
    read: u64,
}

nsh_core::pooled_thread_local! {
    static ROWS: RefCell<RowCache> = RefCell::default();
}

impl RowCache {
    /// The cells of `row`: kept ones when it is the same object as a row
    /// read lately, else read (and kept when the host can keep it).
    fn row(&mut self, row: JsIn<'_>) -> Result<Rc<RowCells>, PropError> {
        let host = row.host();
        let key = row.raw().0;
        if let Some(cached) = self.rows.get_mut(&key) {
            // The raw value is only a hint (a host may reuse it for
            // another object): the kept object must be this one.
            let same = cached.keep.value(host).is_some_and(|kept| {
                let same = host.same_value(kept, row.raw());
                host.free(kept);
                same
            });
            if same {
                cached.read = self.generation;
                return Ok(cached.cells.clone());
            }
            self.rows.remove(&key);
        }
        let cells = Rc::new(RowCells::read(row)?);
        if let Some(keep) = host.retain(row.raw()) {
            self.rows.insert(
                key,
                CachedRow {
                    keep,
                    cells: cells.clone(),
                    read: self.generation,
                },
            );
        }
        Ok(cells)
    }

    /// Lets go of rows no table was given in the last few reads.
    fn evict(&mut self) {
        let oldest = self.generation.saturating_sub(CACHED_READS);
        self.rows.retain(|_, row| row.read > oldest);
    }
}

impl JsValue for DataTableRows {
    fn ts_type(_types: &mut TsTypes) -> String {
        "T[]".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        let len = value
            .array_len()?
            .ok_or_else(|| value.expected("an array of rows"))?;
        let mut data = DataTableRows {
            len,
            ..Default::default()
        };
        ROWS.with(|cache| {
            // A row's getter running JS that reads another table's `data`
            // finds the cache busy: that read goes without it.
            let mut cache = cache
                .try_borrow_mut()
                .ok()
                .filter(|_| len <= CACHED_ROWS_MAX);
            if let Some(cache) = &mut cache {
                cache.generation += 1;
            }
            for r in 0..len {
                let row = value.index(r)?;
                let row = row.get();
                let cells = match (row.kind(), &mut cache) {
                    (JsKind::Array | JsKind::Object, Some(cache)) => cache.row(row)?,
                    (JsKind::Array | JsKind::Object, None) => Rc::new(RowCells::read(row)?),
                    _ => continue,
                };
                data.put(r, &cells);
            }
            if let Some(cache) = &mut cache {
                cache.evict();
            }
            Ok(data)
        })
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        // Rows as objects of their named fields (array rows by position).
        let mut rows = Vec::with_capacity(self.len);
        for r in 0..self.len {
            let row = JsOwned::new(host, host.new_object()?);
            let named = self.names.iter().map(|(k, &c)| (k.clone(), &self.named[c]));
            let indexed = self
                .indexed
                .iter()
                .enumerate()
                .map(|(i, c)| (i.to_string(), c));
            for (key, column) in named.chain(indexed) {
                let raw = match &column[r] {
                    Cell::Empty => continue,
                    Cell::Number(n) => host.new_number(*n),
                    Cell::Bool(b) => host.new_bool(*b),
                    Cell::Text(s) => host.new_string(s)?,
                };
                host.set_field(row.get().raw(), &key, raw)?;
            }
            rows.push(row);
        }
        let raws = rows.into_iter().map(JsOwned::into_raw).collect();
        Ok(JsOwned::new(host, host.new_array(raws)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rows_hash_follows_every_field_of_it_alone() {
        let rows = |b: &str| {
            DataTableRows::from_objects(vec![
                vec![("a", Cell::Text("1".into())), ("b", Cell::Text(b.into()))],
                vec![("a", Cell::Text("2".into())), ("b", Cell::Text("z".into()))],
            ])
        };
        let (x, y) = (rows("x"), rows("y"));
        assert_eq!(x.row_hash(0), rows("x").row_hash(0));
        assert_ne!(x.row_hash(0), y.row_hash(0));
        assert_eq!(x.row_hash(1), y.row_hash(1));
    }

    #[test]
    fn cells_holding_nan_are_equal() {
        assert_eq!(Cell::Number(f64::NAN), Cell::Number(f64::NAN));
        assert_ne!(Cell::Number(f64::NAN), Cell::Empty);
        assert_ne!(Cell::Number(1.0), Cell::Number(2.0));
        let rows = || DataTableRows::new(2).numbers("change", [f64::NAN, 1.5]);
        assert_eq!(rows(), rows(), "the same data with a NaN is unchanged");
        assert_eq!(rows().row_hash(0), rows().row_hash(0));
    }

    #[test]
    fn numbers_print_like_js() {
        assert_eq!(Cell::Number(3.0).text(), "3");
        assert_eq!(Cell::Number(-0.5).text(), "-0.5");
        assert_eq!(Cell::Number(f64::NAN).text(), "");
        assert_eq!(Cell::Bool(true).text(), "true");
        assert_eq!(Cell::Empty.text(), "");
    }

    #[test]
    fn rust_columns_fill_their_rows() {
        let rows = DataTableRows::new(3)
            .texts("symbol", ["AAPL", "MSFT", "NVDA", "past the rows"])
            .numbers("change", [1.2, -0.4, f64::NAN])
            .bools("open", [true])
            .numbers("change", [0.5]);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows.cell(2, "symbol", 0).text(), "NVDA");
        assert_eq!(
            rows.cell(0, "change", 0),
            &Cell::Number(0.5),
            "given again: replaced"
        );
        assert_eq!(rows.cell(1, "change", 0), &Cell::Empty);
        assert_eq!(rows.cell(0, "open", 0).text(), "true");
        assert_eq!(rows.cell(2, "open", 0), &Cell::Empty);
        assert_eq!(rows.cell(0, "missing", 5), &Cell::Empty);
        let signs = DataTableRows::new(2).numbers("change", [1.2, -0.4]);
        assert_eq!(signs.cell(0, "change", 0).sign(), Some(true));
        assert_eq!(signs.cell(1, "change", 0).sign(), Some(false));
        let owned = ["+1.2%".to_owned(), "\u{2212}0.4%".to_owned()];
        let borrowed = DataTableRows::new(2).texts("change", owned.iter().map(String::as_str));
        assert_eq!(borrowed.cell(0, "change", 0).text(), "+1.2%");
        assert_eq!(borrowed.cell(0, "change", 0).sign(), Some(true));
        assert_eq!(borrowed.cell(1, "change", 0).sign(), Some(false));
    }

    #[test]
    fn cells_are_found_by_key_or_position() {
        let objects = DataTableRows::from_objects(vec![
            vec![("a", Cell::Number(1.0)), ("b", Cell::Text("x".into()))],
            vec![("b", Cell::Text("y".into()))],
        ]);
        assert_eq!(objects.len(), 2);
        assert_eq!(objects.cell(0, "a", 7), &Cell::Number(1.0));
        assert_eq!(objects.cell(1, "a", 0), &Cell::Empty);
        assert_eq!(objects.cell(1, "b", 0).text(), "y");
        assert_eq!(objects.cell(9, "b", 0), &Cell::Empty);
        let arrays = DataTableRows::from_arrays(vec![
            vec![Cell::Number(1.0), Cell::Text("x".into())],
            vec![Cell::Number(2.0)],
        ]);
        assert_eq!(arrays.cell(1, "anything", 0), &Cell::Number(2.0));
        assert_eq!(arrays.cell(0, "anything", 1).text(), "x");
        assert_eq!(arrays.cell(1, "anything", 1), &Cell::Empty);
    }

    #[test]
    fn mixed_object_and_array_rows_keep_each_rows_cells() {
        let mut mixed = DataTableRows {
            len: 3,
            ..Default::default()
        };
        mixed.put(0, &RowCells::Array(vec![(0, Cell::Text("Fig".into()))]));
        mixed.put(
            1,
            &RowCells::Object(vec![
                ("name".into(), Cell::Text("Apple".into())),
                ("price".into(), Cell::Number(1.0)),
            ]),
        );
        mixed.put(
            2,
            &RowCells::Object(vec![("price".into(), Cell::Number(2.0))]),
        );

        assert_eq!(mixed.cell(0, "name", 0).text(), "Fig");
        assert_eq!(mixed.cell(0, "price", 1), &Cell::Empty);
        assert_eq!(mixed.cell(0, "missing", 0).text(), "Fig");
        assert_eq!(mixed.cell(1, "name", 0).text(), "Apple");
        assert_eq!(mixed.cell(1, "price", 1), &Cell::Number(1.0));
        assert_eq!(mixed.cell(2, "name", 0), &Cell::Empty);
        assert_eq!(mixed.cell(2, "price", 1), &Cell::Number(2.0));
        assert_eq!(mixed.cell(2, "missing", 0), &Cell::Empty);
    }
}
