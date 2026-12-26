//! The display map: how the text is laid out in display rows. Tabs advance
//! to the next tab stop, widths come from the editor's font (measured once
//! per character and cached), long lines soft-wrap at a width, a folded
//! range shows as its first line alone, and a replaced range (a replacing
//! decoration's label) is one unit as wide as its label: its text is not
//! drawn, and a press is before or after it.
//!
//! Rows are kept in one vector with the first row of every line beside it,
//! so line → row is an index and row → line a field; an edit lays out only
//! the lines it touched and shifts the rows after them. Without soft wrap a
//! row is a line and nothing is measured while laying out: a row's width is
//! measured when `widest_row` first needs it.
//!
//! The app's decorations can set another font on stretches of the text
//! ([`FontRun`]): those are measured in their font, and a row is as tall as
//! the tallest font on it.
//!
//! The app's blocks ([`Block`]) are room above a line's first row or below
//! its last: each row has a slot, its text and the room of the blocks
//! beside it, so the rows' tops, the scrolling and everything placed by
//! rows count them, while a row's own top and height stay its text's.
//!
//! A very long row (a minified file's one line) draws its first
//! [`DRAWN_CHARS`] characters, and an edit in a very long wrapped line wraps
//! again only the rows around it, so neither costs what the line is long.

use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
};

use nsh_core::geometry::Points;
use ropey::Rope;
use rustc_hash::FxHashMap;
use unicode_segmentation::{GraphemeIndices, UnicodeSegmentation};

use super::{
    buffer::{Bias, Buffer, Change, LineSpan, map_offset},
    diagnostics::{self, Mark},
    fold::FoldRange,
    line_break::{self, text_break},
    state::Font,
    types::RowLayout,
};

/// A replaced range's label: the decoration it is (its index in the
/// editor's decorations) and its width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Label {
    pub(crate) item: usize,
    pub(crate) width: f32,
}

/// A range of the text shown as its label, on one row.
pub(crate) type Replaced = Mark<Label>;

/// A stretch of the text in another font than the editor's (a
/// decoration's `fontFamily` / `fontSize`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FontRun {
    /// Its bytes (not empty).
    pub(crate) range: Range<usize>,
    /// Its font: an index into the fonts given with the runs
    /// ([`DisplayMap::set_fonts`]).
    pub(crate) face: usize,
}

/// A block of the app's (`blocks`): room above or below a line, anchored
/// at the line's start (above) or end (below) and carried with the text.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Block {
    /// Its line's start (above) or end (below), in bytes.
    pub(crate) anchor: usize,
    /// The line it stands beside.
    pub(crate) line: usize,
    pub(crate) above: bool,
    /// Its height in points, as the app gave it (not negative).
    pub(crate) height: f32,
    /// Its index in the editor's blocks.
    pub(crate) item: usize,
}

/// A block in view ([`DisplayMap::blocks_in`]): its index in the editor's
/// blocks, its top in the rows' box and its height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PlacedBlock {
    pub(crate) item: usize,
    pub(crate) top: Points,
    pub(crate) height: Points,
}

/// One display row: a line, or the part of a soft-wrapped line one row
/// shows, or a fold's first line.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Row {
    /// The line the row shows (a fold's row: the fold's first line).
    pub(crate) line: usize,
    /// What it shows: byte offsets of the text, without the line break.
    pub(crate) range: Range<usize>,
    /// Whether the row starts its line (false for a wrapped line's
    /// continuation rows).
    pub(crate) first: bool,
    /// Where the row's text starts: a continuation row starts at its
    /// line's indentation, other rows at zero.
    pub(crate) indent: Points,
}

/// Texts of more rows than this measure their rows' widths as the rows
/// show ([`DisplayMap::measure_rows`]), never all at once: measuring every
/// row of a long text takes tens of milliseconds.
const EAGER_ROWS: usize = 20_000;

/// How many characters of a row are laid out and drawn (Monaco's
/// `stopRenderingLineAfter`). The rest stays in the text: it is selected,
/// copied, searched and edited as any other, and everything placed past the
/// cut is placed at it. Text engines lay a row out whole, so without a cut a
/// line of a million characters takes seconds.
pub(crate) const DRAWN_CHARS: usize = 10_000;

/// A place further into its row than this (in bytes) is looked up among the
/// row's x's, kept from the last one asked for, rather than measured from the
/// row's start: a search has hundreds of matches on a very long row.
const LONG_ROW: usize = 1_000;

/// What stands after a row's text where [`DRAWN_CHARS`] cut it.
pub(crate) const CUT_MARK: &str = " ⋯ ";

/// A wrapped line longer than this (in bytes) is wrapped again around an edit
/// only ([`DisplayMap::rewrap`]); wrapping a shorter one whole is quick.
const LONG_LINE: usize = 10_000;

/// The x of the units of one row: where each starts (a byte offset of the
/// text) and its x, the indent left out, with the drawn text's end last.
#[derive(Default)]
struct LongRow {
    row: usize,
    starts: Vec<(usize, f32)>,
}

/// The text laid out in display rows.
pub(crate) struct DisplayMap {
    fonts: Fonts,
    /// The height of a row in the editor's font.
    line_height: f32,
    /// The top of every row's slot (the room of the blocks above it, its
    /// text, the room of those below it) and the bottom of the last; empty
    /// while every row is `line_height` tall and there are no blocks.
    tops: Vec<f32>,
    /// With blocks: each row's room above its text and its text's height.
    inner: Vec<(f32, f32)>,
    /// The app's blocks, by anchor (above before below at one anchor, then
    /// in the app's order).
    blocks: Vec<Block>,
    wrap_width: Option<Points>,
    folds: Vec<FoldRange>,
    rows: Vec<Row>,
    /// The first row of every line; a hidden line has its fold's row.
    line_rows: Vec<usize>,
    /// Each row's width, indent included; NaN until measured.
    widths: RefCell<Vec<f32>>,
    /// The widest row, until the rows change.
    widest: Cell<Option<f32>>,
    /// The text the rows were laid out from, for measuring rows lazily (a
    /// rope's clone shares its chunks).
    rope: Rope,
    /// The x of each unit of the last row longer than [`LONG_ROW`] that was
    /// asked for one, until the rows change ([`Self::x_in_row`]).
    long_row: RefCell<LongRow>,
    /// A line's text while it is wrapped, reused.
    scratch: String,
    /// A setting changed since the last rebuild: an edit lays everything
    /// out again.
    dirty: bool,
    /// Presses land on whole Cells (a terminal's): a point anywhere in a
    /// grapheme's Cells is before it, as a terminal's cursor stands on the
    /// character it is before. Elsewhere the nearer edge wins.
    cells: bool,
}

impl DisplayMap {
    /// `measure`: the width of a string on one line in the editor's font
    /// (the view passes `measure_text`). Widths are cached per char (sums
    /// of chars: monospace fonts, and close enough elsewhere; a grapheme of
    /// several chars, as an emoji with a modifier, is measured whole); a
    /// tab advances to the next stop, every `tab_size` spaces.
    pub(crate) fn new(measure: Rc<dyn Fn(&str) -> Points>, tab_size: u32) -> DisplayMap {
        DisplayMap {
            fonts: Fonts {
                base: Metrics::new(measure, tab_size),
                faces: Vec::new(),
                runs: Vec::new(),
                replaced: Vec::new(),
            },
            line_height: 20.0,
            tops: Vec::new(),
            inner: Vec::new(),
            blocks: Vec::new(),
            wrap_width: None,
            folds: Vec::new(),
            rows: vec![Row {
                line: 0,
                range: 0..0,
                first: true,
                indent: Points::ZERO,
            }],
            line_rows: vec![0],
            widths: RefCell::new(vec![0.0]),
            widest: Cell::new(Some(0.0)),
            rope: Rope::new(),
            long_row: RefCell::default(),
            scratch: String::new(),
            dirty: false,
            cells: false,
        }
    }

    /// Whether presses land on whole Cells ([`Self::offset_at`]): a
    /// terminal reports a press at its Cell's center.
    pub(crate) fn set_cells(&mut self, cells: bool) {
        self.cells = cells;
    }

    /// Whether presses land on whole Cells (a terminal's text).
    pub(crate) fn cells(&self) -> bool {
        self.cells
    }

    /// A new font: the widths measured are dropped. Takes effect with the
    /// next [`Self::rebuild`].
    pub(crate) fn set_measure(&mut self, measure: Rc<dyn Fn(&str) -> Points>) {
        let tab_size = self.fonts.base.tab_size;
        self.fonts.base = Metrics::new(measure, tab_size);
        self.dirty = true;
    }

    /// The height of a row in the editor's font. Takes effect with the
    /// next [`Self::rebuild`].
    pub(crate) fn set_line_height(&mut self, line_height: Points) {
        if self.line_height != line_height.0 {
            self.line_height = line_height.0;
            self.dirty = true;
        }
    }

    /// The columns between tab stops.
    pub(crate) fn tab_size(&self) -> u32 {
        self.fonts.base.tab_size
    }

    /// Takes effect with the next [`Self::rebuild`].
    pub(crate) fn set_tab_size(&mut self, tab_size: u32) {
        if self.fonts.base.tab_size != tab_size {
            self.fonts.base.tab_size = tab_size;
            for face in &mut self.fonts.faces {
                face.metrics.tab_size = tab_size;
            }
            self.dirty = true;
        }
    }

    /// The fonts the app's decorations set (`fonts`, their measures made
    /// by `measure` unless kept from before) and the stretches in them
    /// (`runs`, sorted, not overlapping): the lines whose fonts changed are
    /// laid out again. Returns whether any lines were laid out again.
    pub(crate) fn set_fonts(
        &mut self,
        buffer: &Buffer,
        fonts: Vec<Font>,
        runs: Vec<FontRun>,
        measure: impl Fn(&Font) -> Rc<dyn Fn(&str) -> Points>,
    ) -> bool {
        let old_fonts = self.install_faces(fonts, measure);
        let old_runs = std::mem::replace(&mut self.fonts.runs, runs);
        let Some(changed) = changed_bytes(&old_runs, &old_fonts, &self.fonts) else {
            return false;
        };
        if self.dirty {
            self.rebuild(buffer);
            return true;
        }
        let first = buffer.line_of(changed.start);
        let last = buffer.line_of(changed.end);
        self.relayout_lines(buffer, first..last + 1);
        true
    }

    /// The fonts and runs the next [`Self::rebuild`] lays everything out
    /// with (a new text, font or text size); an edit moves the runs it has
    /// instead ([`Self::carry_runs`]).
    pub(crate) fn carry_fonts(
        &mut self,
        fonts: Vec<Font>,
        runs: Vec<FontRun>,
        measure: impl Fn(&Font) -> Rc<dyn Fn(&str) -> Points>,
    ) {
        self.install_faces(fonts, measure);
        self.fonts.runs = runs;
    }

    /// Makes `fonts` the faces, keeping the measured widths of those
    /// there were; returns the old faces' fonts.
    fn install_faces(
        &mut self,
        fonts: Vec<Font>,
        measure: impl Fn(&Font) -> Rc<dyn Fn(&str) -> Points>,
    ) -> Vec<Font> {
        let tab_size = self.fonts.base.tab_size;
        let mut old = std::mem::take(&mut self.fonts.faces);
        let old_fonts = old.iter().map(|f| f.font.clone()).collect();
        self.fonts.faces = fonts
            .into_iter()
            .map(|font| match old.iter().position(|f| f.font == font) {
                Some(i) => old.swap_remove(i),
                None => Face {
                    metrics: Metrics::new(measure(&font), tab_size),
                    font,
                },
            })
            .collect();
        old_fonts
    }

    /// Lays out again `lines` (their text unchanged), with the folds
    /// among them.
    fn relayout_lines(&mut self, buffer: &Buffer, lines: Range<usize>) {
        let rope = buffer.rope();
        let count = self.line_rows.len();
        let (mut a, mut b) = (lines.start.min(count), lines.end.min(count));
        // Whole folds: a fold's lines are laid out as its row.
        for fold in &self.folds {
            if fold.start <= b && fold.end >= a {
                a = a.min(fold.start);
                b = b.max(fold.end + 1).min(count);
            }
        }
        if a >= b {
            return;
        }
        let r0 = self.line_rows[a];
        let r1 = if b < count {
            self.line_rows[b]
        } else {
            self.rows.len()
        };
        let folds: Vec<FoldRange> = self
            .folds
            .iter()
            .filter(|f| f.start >= a && f.start < b)
            .copied()
            .collect();
        let mut laid = Laid::default();
        layout_lines(
            &self.fonts,
            self.wrap_width,
            rope,
            a..b,
            buffer.line_start(a),
            &folds,
            r0,
            &mut laid,
            &mut self.scratch,
        );
        let old_rows = self.rows.len();
        let new_rows = laid.rows.len();
        let row_delta = new_rows as isize - (r1 - r0) as isize;
        self.rows.splice(r0..r1, laid.rows);
        self.line_rows.splice(a..b, laid.line_rows);
        if row_delta != 0 {
            for row in &mut self.line_rows[b..] {
                *row = shift(*row, row_delta);
            }
        }
        self.splice_widths_and_widest(rope, old_rows, r0, r1, laid.widths);
        self.update_tops(r0, r1 - r0, new_rows);
    }

    /// The width rows wrap at; None: no soft wrap. Takes effect with the
    /// next [`Self::rebuild`].
    pub(crate) fn set_wrap_width(&mut self, width: Option<Points>) {
        if self.wrap_width != width {
            self.wrap_width = width;
            self.dirty = true;
        }
    }

    /// The folded ranges (sorted, not overlapping). Takes effect with the
    /// next [`Self::rebuild`], which drops those that are empty, overlap
    /// an earlier one or end past the last line.
    pub(crate) fn set_folds(&mut self, folds: Vec<FoldRange>) {
        self.folds = folds;
        self.dirty = true;
    }

    /// The folded ranges.
    pub(crate) fn folds(&self) -> &[FoldRange] {
        &self.folds
    }

    /// The ranges shown as their labels.
    pub(crate) fn replaced(&self) -> &[Replaced] {
        &self.fonts.replaced
    }

    /// Shows `replaced` (sorted, not overlapping, each on one line) as
    /// their labels, laying out again only the lines whose labels changed.
    /// Whether anything changed.
    pub(crate) fn set_replaced(&mut self, buffer: &Buffer, replaced: Vec<Replaced>) -> bool {
        if replaced == self.fonts.replaced {
            return false;
        }
        let mut lines: Vec<usize> = Vec::new();
        {
            // The marks in one list and not the other, by a merge of both.
            let (old, new) = (&self.fonts.replaced, &replaced);
            let (mut i, mut j) = (0, 0);
            while i < old.len() || j < new.len() {
                let take_old = match (old.get(i), new.get(j)) {
                    (Some(a), Some(b)) if a == b => {
                        i += 1;
                        j += 1;
                        continue;
                    }
                    (Some(a), Some(b)) => {
                        (a.range.start, a.range.end) <= (b.range.start, b.range.end)
                    }
                    (Some(_), None) => true,
                    (None, _) => false,
                };
                let mark = if take_old {
                    i += 1;
                    &old[i - 1]
                } else {
                    j += 1;
                    &new[j - 1]
                };
                lines.push(buffer.line_of(mark.range.start));
            }
        }
        self.fonts.replaced = replaced;
        if self.dirty {
            // A rebuild follows.
            return true;
        }
        lines.sort_unstable();
        lines.dedup();
        for line in lines.into_iter().rev() {
            self.relayout_lines(buffer, line..line + 1);
        }
        true
    }

    /// Carries the replaced ranges through `changes`, as the decorations
    /// they are: [`Self::edited`] lays out the edited lines with them, until
    /// the editor sets them again.
    pub(crate) fn adjust_replaced(&mut self, changes: &[Change]) {
        if !self.fonts.replaced.is_empty() {
            let reach = self.fonts.replaced.iter().map(|m| m.range.len()).max();
            diagnostics::adjust(&mut self.fonts.replaced, reach.unwrap_or(0), changes);
        }
    }

    /// The app's blocks (`items`: each one's line, whether above it, its
    /// height and its index in the editor's blocks), each line clamped to
    /// the text's. Whether they changed; the rows' tops are laid out again
    /// with them.
    pub(crate) fn set_blocks(
        &mut self,
        buffer: &Buffer,
        items: impl IntoIterator<Item = (usize, bool, f32, usize)>,
    ) -> bool {
        let last = buffer.line_count() - 1;
        let mut blocks: Vec<Block> = items
            .into_iter()
            .map(|(line, above, height, item)| {
                let line = line.min(last);
                Block {
                    anchor: anchor_of(buffer, line, above),
                    line,
                    above,
                    height: if height.is_finite() {
                        height.max(0.0)
                    } else {
                        0.0
                    },
                    item,
                }
            })
            .collect();
        blocks.sort_by_key(|b| (b.anchor, !b.above));
        if blocks == self.blocks {
            return false;
        }
        self.blocks = blocks;
        self.build_tops();
        true
    }

    /// Whether there are blocks.
    pub(crate) fn has_blocks(&self) -> bool {
        !self.blocks.is_empty()
    }

    /// Carries the blocks through `changes` (the edit `buffer` just took),
    /// before [`Self::edited`] lays out the lines it touched: each keeps to
    /// its line's text (one above a line moves with what follows its start,
    /// one below with what precedes its end), then takes its line's start
    /// or end again. A block whose line was deleted stays where the text
    /// was, beside the line there now. Only the blocks from the first
    /// change on are touched.
    pub(crate) fn carry_blocks(&mut self, buffer: &Buffer, changes: &[Change]) {
        let Some(first) = changes.iter().map(|c| c.range.start).min() else {
            return;
        };
        let from = self.blocks.partition_point(|b| b.anchor < first);
        if from == self.blocks.len() {
            return;
        }
        for block in &mut self.blocks[from..] {
            let bias = match block.above {
                true => Bias::Right,
                false => Bias::Left,
            };
            let at = map_offset(changes, block.anchor, bias);
            block.line = buffer.line_of(at);
            block.anchor = anchor_of(buffer, block.line, block.above);
        }
        // Lines joined by the edit can bring a block above a line after one
        // below it.
        self.blocks.sort_by_key(|b| (b.anchor, !b.above));
    }

    /// The blocks of display rows `rows` (their room in their rows' slots),
    /// each with its place in the rows' box. Blocks of one line on one side
    /// stand in the app's order; the blocks of lines a fold hides, and those
    /// below a fold's first line, are not shown.
    pub(crate) fn blocks_in(&self, rows: Range<usize>) -> Vec<PlacedBlock> {
        let mut out = Vec::new();
        let count = self.rows.len();
        // The bottom of the last block placed, and its line and side: the
        // next of that line and side goes below it.
        let mut stack: Option<(usize, bool, f32)> = None;
        for block in &self.blocks {
            let height = self.block_height(block);
            if height <= 0.0 || self.is_hidden(block.line) {
                continue;
            }
            if !block.above && self.is_folded(block.line) {
                continue;
            }
            let row = match block.above {
                true => self.line_row(block.line),
                // Its line's last row: the one before the next line's.
                false => match block.line + 1 < self.line_rows.len() {
                    true => self.line_rows[block.line + 1] - 1,
                    false => count - 1,
                },
            };
            let top = match stack {
                Some((line, above, bottom)) if line == block.line && above == block.above => bottom,
                _ if block.above => self.slot_top(row).0,
                _ => self.row_top(row).0 + self.row_height(row).0,
            };
            stack = Some((block.line, block.above, top + height));
            if rows.contains(&row) {
                out.push(PlacedBlock {
                    item: block.item,
                    top: Points(top),
                    height: Points(height),
                });
            }
        }
        out
    }

    /// Lays the whole text out again (a new text, font, tab size, width or
    /// folds).
    pub(crate) fn rebuild(&mut self, buffer: &Buffer) {
        let rope = buffer.rope();
        let line_count = buffer.line_count();
        self.folds = valid_folds(std::mem::take(&mut self.folds), line_count);
        let mut laid = Laid {
            rows: Vec::with_capacity(line_count),
            widths: Vec::with_capacity(line_count),
            line_rows: Vec::with_capacity(line_count),
        };
        layout_lines(
            &self.fonts,
            self.wrap_width,
            rope,
            0..line_count,
            0,
            &self.folds,
            0,
            &mut laid,
            &mut self.scratch,
        );
        self.rows = laid.rows;
        *self.widths.get_mut() = laid.widths;
        self.line_rows = laid.line_rows;
        self.widest.set(None);
        self.long_row.get_mut().starts.clear();
        self.rope = rope.clone();
        self.dirty = false;
        self.build_tops();
    }

    /// Lays out again only the lines of `span` (`LineSpan` from the
    /// buffer), shifting the rows after it; folds whose lines changed are
    /// dropped (their lines show again), those after the span shifted.
    /// `changes` are the edit's.
    pub(crate) fn edited(&mut self, buffer: &Buffer, span: LineSpan, changes: &[Change]) {
        let rope = buffer.rope();
        let old_lines = self.line_rows.len();
        let LineSpan {
            first,
            old_count,
            new_count,
        } = span;
        // A span that does not fit the rows laid out (a change the map
        // missed, or a setting changed) lays everything out again.
        if self.dirty
            || first + old_count > old_lines
            || old_lines + new_count != buffer.line_count() + old_count
        {
            self.rebuild(buffer);
            return;
        }
        let delta = new_count as isize - old_count as isize;

        // The old lines `a..b` are laid out again: the span's, and the
        // whole of every fold it touches.
        let (mut a, mut b) = (first, first + old_count);
        let mut folds = Vec::with_capacity(self.folds.len());
        for fold in &self.folds {
            if fold.end < first {
                folds.push(*fold);
            } else if fold.start >= first + old_count {
                folds.push(FoldRange {
                    start: shift(fold.start, delta),
                    end: shift(fold.end, delta),
                });
            } else {
                a = a.min(fold.start);
                b = b.max(fold.end + 1);
            }
        }
        self.folds = folds;

        // Neither `a` nor `b` is hidden: folds kept end before the span or
        // start after it, and folds do not overlap.
        let mut r0 = self.line_rows[a];
        let mut r1 = if b < old_lines {
            self.line_rows[b]
        } else {
            self.rows.len()
        };
        let new_b = shift(b, delta);
        let mut byte_delta = if r1 < self.rows.len() {
            buffer.line_start(new_b) as isize - self.rows[r1].range.start as isize
        } else {
            0
        };

        let laid = match self.rewrap(buffer, a..b, new_b, r0..r1, changes) {
            Some((rows, moved, laid)) => {
                (r0, r1, byte_delta) = (rows.start, rows.end, moved);
                laid
            }
            None => {
                let mut laid = Laid::default();
                layout_lines(
                    &self.fonts,
                    self.wrap_width,
                    rope,
                    a..new_b,
                    buffer.line_start(a),
                    &[],
                    r0,
                    &mut laid,
                    &mut self.scratch,
                );
                laid
            }
        };
        let old_rows = self.rows.len();
        let new_rows = laid.rows.len();
        let row_delta = new_rows as isize - (r1 - r0) as isize;
        let new_firsts = laid.line_rows.len();

        self.rows.splice(r0..r1, laid.rows);
        if delta != 0 || byte_delta != 0 {
            for row in &mut self.rows[r0 + new_rows..] {
                row.line = shift(row.line, delta);
                row.range = shift(row.range.start, byte_delta)..shift(row.range.end, byte_delta);
            }
        }
        self.line_rows.splice(a..b, laid.line_rows);
        if row_delta != 0 {
            for row in &mut self.line_rows[a + new_firsts..] {
                *row = shift(*row, row_delta);
            }
        }
        self.rope = rope.clone();
        self.splice_widths_and_widest(rope, old_rows, r0, r1, laid.widths);
        self.update_tops(r0, r1 - r0, new_rows);
    }

    /// Wraps a very long line again around an edit in it (`changes`): the
    /// rows laid out again, which take the place of the rows returned (some
    /// of the line's `rows`), and how far the text after them moved. The rows
    /// before keep their breaks, as those depend on nothing past them, and so
    /// do the rows from the first one after the edit that starts where a row
    /// did (a sum of widths rounds by where it starts, so a word that exactly
    /// fills a row can break otherwise than when the line is wrapped whole).
    /// `None` where the whole line has to be wrapped: lines `old` are
    /// more than one, or are not one line up to `new_end`, the line is short,
    /// or something else than its text decides its breaks (labels, fonts, its
    /// indentation, whether it is ASCII).
    fn rewrap(
        &mut self,
        buffer: &Buffer,
        old: Range<usize>,
        new_end: usize,
        rows: Range<usize>,
        changes: &[Change],
    ) -> Option<(Range<usize>, isize, Laid)> {
        let width = self.wrap_width?;
        let line = old.start;
        if old.len() != 1
            || new_end != line + 1
            || !self.fonts.runs.is_empty()
            || !self.fonts.replaced.is_empty()
        {
            return None;
        }
        let start = buffer.line_start(line);
        let new_len = buffer.line_end(line) - start;
        let old_len = self.rows[rows.end - 1].range.end - self.rows[rows.start].range.start;
        if new_len.min(old_len) <= LONG_LINE || self.rows[rows.start].range.start != start {
            return None;
        }
        let edited = changed_range(changes)?;
        let moved = new_len as isize - old_len as isize;
        let mut text = std::mem::take(&mut self.scratch);
        read_into(buffer.rope(), start..start + new_len, &mut text);
        let ascii = text.is_ascii();
        let was_ascii = self
            .rope
            .byte_slice(start..start + old_len)
            .chunks()
            .all(str::is_ascii);
        if ascii != was_ascii || edited.start <= start + leading_blanks(&text) {
            self.scratch = text;
            return None;
        }
        // The edit can let what starts its row fit on the row before; one
        // row more is before anything it can reach.
        let line_rows = &self.rows[rows.clone()];
        let at = line_rows.partition_point(|row| row.range.start <= edited.start);
        let from = at.saturating_sub(3);
        let first = line_rows[from].range.start - start;
        // Past the context a break looks at before its row, a row starting
        // where one did is followed by the same rows.
        let settled = edited.end + line_break::BREAK_CONTEXT;
        let mut to = at;
        let mut laid = Laid::default();
        laid.line_rows.push(rows.start);
        let mut stopped = false;
        wrap_line(
            &self.fonts,
            width,
            line,
            start,
            &text,
            first,
            &mut |offset| {
                if start + offset < settled {
                    return false;
                }
                let was = shift(start + offset, -moved);
                while line_rows.get(to).is_some_and(|row| row.range.start < was) {
                    to += 1;
                }
                stopped = line_rows.get(to).is_some_and(|row| row.range.start == was);
                stopped
            },
            &mut laid,
        );
        if !stopped {
            to = line_rows.len();
        }
        self.scratch = text;
        Some((rows.start + from..rows.start + to, moved, laid))
    }

    /// Splices `new_widths` into `self.widths[r0..r1]` while keeping
    /// `self.widest` cached when possible:
    /// - Crossing from lazy (`> EAGER_ROWS`) into eager (`<= EAGER_ROWS`)
    ///   clears `widest` so `widest_row` measures any remaining unmeasured rows.
    /// - Otherwise, if `widest` was already known, we measure only the newly
    ///   spliced rows when eager (or up to 64 rows when replacing a previous
    ///   widest row in lazy mode) and keep `widest` in O(edited rows) unless
    ///   a removed row held the previous maximum and shrank.
    fn splice_widths_and_widest(
        &mut self,
        rope: &Rope,
        old_rows: usize,
        r0: usize,
        r1: usize,
        new_widths: Vec<f32>,
    ) {
        self.long_row.get_mut().starts.clear();
        let new_rows = new_widths.len();
        let prev_widest = self.widest.get();
        let old_eager = old_rows <= EAGER_ROWS;
        let new_eager = self.rows.len() <= EAGER_ROWS;
        let widths = self.widths.get_mut();
        let removed_max = prev_widest
            .is_some_and(|pw| pw > 0.0 && widths[r0..r1].iter().any(|w| !w.is_nan() && *w >= pw));
        widths.splice(r0..r1, new_widths);
        let Some(pw) = prev_widest else {
            return;
        };
        if !old_eager && new_eager {
            self.widest.set(None);
            return;
        }
        let measure_new = new_eager || (removed_max && new_rows <= 64);
        let mut new_max = 0.0f32;
        for (index, width) in widths.iter_mut().enumerate().skip(r0).take(new_rows) {
            if width.is_nan() {
                if !measure_new {
                    continue;
                }
                *width = measured_row(&self.fonts, &self.rows, rope, index, &mut self.scratch);
            }
            new_max = new_max.max(*width);
        }
        if removed_max && new_max < pw {
            self.widest.set(None);
        } else {
            self.widest.set(Some(pw.max(new_max)));
        }
    }

    /// Whether rows need their tops kept: a font of the runs is taller
    /// than a line, or there are blocks.
    fn needs_tops(&self) -> bool {
        let lh = self.line_height;
        !self.blocks.is_empty()
            || (!self.fonts.runs.is_empty() && self.fonts.faces.iter().any(|f| f.height() > lh))
    }

    /// Every row's top, laid out from the first row (none while every row
    /// is a line tall and there are no blocks).
    fn build_tops(&mut self) {
        self.tops = Vec::new();
        self.inner = Vec::new();
        if !self.needs_tops() {
            return;
        }
        let (bottom, tops, inner) = self.slots_of(0..self.rows.len(), 0.0);
        self.tops = tops;
        self.tops.push(bottom);
        self.inner = inner;
    }

    /// The slots of rows `rows` (laid out, with the rows after them) from
    /// `y`: their tops, with blocks each one's room above its text and its
    /// text's height, and the bottom of the last.
    fn slots_of(&self, rows: Range<usize>, y: f32) -> (f32, Vec<f32>, Vec<(f32, f32)>) {
        let lh = self.line_height;
        if self.blocks.is_empty() {
            let (bottom, tops) = self.fonts.tops_of(&self.rows[rows], y, lh);
            return (bottom, tops, Vec::new());
        }
        let room = self.block_room();
        let first_line = self.rows.get(rows.start).map_or(0, |r| r.line);
        let mut at = room.partition_point(|r| r.0 < first_line);
        let start = self.rows.get(rows.start).map_or(0, |r| r.range.start);
        let mut run = self.fonts.runs.partition_point(|r| r.range.end <= start);
        let mut tops = Vec::with_capacity(rows.len() + 1);
        let mut inner = Vec::with_capacity(rows.len());
        let mut y = y;
        for r in rows {
            let row = &self.rows[r];
            while at < room.len() && room[at].0 < row.line {
                at += 1;
            }
            let here = room.get(at).filter(|e| e.0 == row.line);
            let above = match row.first {
                true => here.map_or(0.0, |e| e.1),
                false => 0.0,
            };
            // Below a line's last row; a folded line's are in the fold.
            let last = self.rows.get(r + 1).is_none_or(|next| next.first);
            let below = match last && !self.is_folded(row.line) {
                true => here.map_or(0.0, |e| e.2),
                false => 0.0,
            };
            let height = self.fonts.row_height(row, &mut run, lh);
            tops.push(y);
            inner.push((above, height));
            y += above + height + below;
        }
        (y, tops, inner)
    }

    /// The room the blocks take beside each line with some: the line, the
    /// room above it and below it, by line.
    fn block_room(&self) -> Vec<(usize, f32, f32)> {
        let mut out: Vec<(usize, f32, f32)> = Vec::new();
        for block in &self.blocks {
            let height = self.block_height(block);
            if height <= 0.0 {
                continue;
            }
            let entry = match out.last_mut() {
                Some(last) if last.0 == block.line => last,
                _ => {
                    out.push((block.line, 0.0, 0.0));
                    out.last_mut().expect("just pushed")
                }
            };
            match block.above {
                true => entry.1 += height,
                false => entry.2 += height,
            }
        }
        out
    }

    /// How tall `block` is: the app's height, in whole rows in a terminal
    /// (rows on another step would land on its Cells unevenly).
    fn block_height(&self, block: &Block) -> f32 {
        if self.cells && self.line_height > 0.0 {
            return (block.height / self.line_height).ceil() * self.line_height;
        }
        block.height
    }

    /// Whether a fold starts at `line` (its first line, shown as a row).
    fn is_folded(&self, line: usize) -> bool {
        self.folds.binary_search_by_key(&line, |f| f.start).is_ok()
    }

    /// The rows' tops after rows `r0..r0 + old_rows` were laid out again
    /// as `new_rows` rows (those before them unchanged, those after them
    /// only moved): the new rows' tops are worked out, the tops after them
    /// move by the difference in height, so an edit that keeps its rows'
    /// heights costs only its rows.
    fn update_tops(&mut self, r0: usize, old_rows: usize, new_rows: usize) {
        if !self.needs_tops() {
            self.tops = Vec::new();
            self.inner = Vec::new();
            return;
        }
        // No tops yet (the first tall row or block), or not those of the
        // rows before the change: all of them.
        let inner_kept = match self.blocks.is_empty() {
            true => self.inner.is_empty(),
            false => self.inner.len() + new_rows == self.rows.len() + old_rows,
        };
        if self.tops.len() + new_rows != self.rows.len() + old_rows + 1 || !inner_kept {
            self.build_tops();
            return;
        }
        // The rows before the change keep their slots, so the first changed
        // slot starts where it did.
        let y0 = self.tops[r0];
        let old_bottom = self.tops[r0 + old_rows];
        let (bottom, tops, inner) = self.slots_of(r0..r0 + new_rows, y0);
        self.tops.splice(r0..r0 + old_rows, tops);
        if !self.blocks.is_empty() {
            self.inner.splice(r0..r0 + old_rows, inner);
        }
        let delta = bottom - old_bottom;
        if delta != 0.0 {
            for top in &mut self.tops[r0 + new_rows..] {
                *top += delta;
            }
        }
    }

    /// Moves the runs with an edit's `changes`, as the decorations they
    /// come from move: a run's start after text inserted there, its end
    /// before it, a run whose text was deleted gone. Only the runs from
    /// the first change on are touched.
    pub(crate) fn carry_runs(&mut self, changes: &[Change]) {
        let Some(first) = changes.iter().map(|c| c.range.start).min() else {
            return;
        };
        let runs = &mut self.fonts.runs;
        let from = runs.partition_point(|r| r.range.end < first);
        let mut emptied = false;
        for run in &mut runs[from..] {
            let start = map_offset(changes, run.range.start, Bias::Right);
            let end = map_offset(changes, run.range.end, Bias::Left);
            run.range = start..end.max(start);
            emptied |= end <= start;
        }
        if emptied {
            runs.retain(|r| !r.range.is_empty());
        }
    }

    /// The top of display row `row`'s text in the rows' box, past the room
    /// of the blocks above it (past the last row: the rows' bottom, then a
    /// line height a row).
    pub(crate) fn row_top(&self, row: usize) -> Points {
        let above = self.inner.get(row).map_or(0.0, |i| i.0);
        Points(self.slot_top(row).0 + above)
    }

    /// The top of display row `row`'s slot in the rows' box: its text's
    /// top, or the room of the blocks above it (past the last row: the
    /// rows' bottom, then a line height a row).
    pub(crate) fn slot_top(&self, row: usize) -> Points {
        let lh = self.line_height;
        if self.tops.is_empty() {
            return Points(lh * row as f32);
        }
        let last = self.tops.len() - 1;
        match self.tops.get(row) {
            Some(top) => Points(*top),
            None => Points(self.tops[last] + lh * (row - last) as f32),
        }
    }

    /// How tall display row `row`'s text is.
    pub(crate) fn row_height(&self, row: usize) -> Points {
        if let Some(inner) = self.inner.get(row) {
            return Points(inner.1);
        }
        if self.tops.is_empty() || row + 1 >= self.tops.len() {
            return Points(self.line_height);
        }
        Points(self.tops[row + 1] - self.tops[row])
    }

    /// Whether blocks stand between display row `row` and the row before
    /// it (guides drawn down the rows stop there).
    pub(crate) fn room_before(&self, row: usize) -> bool {
        if self.inner.is_empty() || row == 0 || row >= self.rows.len() {
            return false;
        }
        let bottom = self.row_top(row - 1).0 + self.row_height(row - 1).0;
        self.row_top(row).0 > bottom
    }

    /// Whether `y` of the rows' box is in a block's room: in a row's slot
    /// but not its text.
    pub(crate) fn in_block_room(&self, y: Points) -> bool {
        if self.inner.is_empty() || y.0 < 0.0 || y >= self.rows_height() {
            return false;
        }
        let row = self.row_at_y(y);
        let top = self.row_top(row);
        y < top || y >= top + self.row_height(row)
    }

    /// The display row whose slot is at `y` of the rows' box (clamped to
    /// the rows): the room of a block is its row's.
    pub(crate) fn row_at_y(&self, y: Points) -> usize {
        let last = self.rows.len() - 1;
        if self.tops.is_empty() {
            let lh = self.line_height.max(1.0);
            return ((y.0 / lh).floor().max(0.0) as usize).min(last);
        }
        self.tops[1..]
            .partition_point(|bottom| *bottom <= y.0)
            .min(last)
    }

    /// The display row a page of `rows` rows (negative: up) moves `row` to:
    /// the one whose slot is that many line heights from `row`'s text, so
    /// a page is a height, the taller rows' and the blocks' room counted;
    /// at least a row on. Below 0 above the first row, the row count past
    /// the last.
    pub(crate) fn paged(&self, row: usize, rows: isize) -> isize {
        let from = row as isize;
        if self.tops.is_empty() || rows == 0 {
            return from + rows;
        }
        let y = self.row_top(row).0 + rows as f32 * self.line_height;
        let to = if y < 0.0 {
            -1
        } else if Points(y) >= self.rows_height() {
            self.rows.len() as isize
        } else {
            self.row_at_y(Points(y)) as isize
        };
        match rows > 0 {
            true => to.max(from + 1),
            false => to.min(from - 1),
        }
    }

    /// Every row's height, with the blocks' room.
    pub(crate) fn rows_height(&self) -> Points {
        self.slot_top(self.rows.len())
    }

    /// The fonts of the text in display row `row` that are not the
    /// editor's, by byte range (the spans the row draws in them).
    pub(crate) fn row_fonts(&self, row: usize) -> Vec<(Range<usize>, &Font)> {
        let row = self.row(row);
        let runs = &self.fonts.runs;
        let from = runs.partition_point(|r| r.range.end <= row.range.start);
        runs[from..]
            .iter()
            .take_while(|r| r.range.start < row.range.end.max(row.range.start + 1))
            .map(|r| (r.range.clone(), &self.fonts.faces[r.face].font))
            .collect()
    }

    /// How many display rows there are (at least 1).
    pub(crate) fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// Display row `row` (clamped to the last).
    pub(crate) fn row(&self, row: usize) -> &Row {
        &self.rows[row.min(self.rows.len() - 1)]
    }

    /// The first row of `line`, or of the fold that hides it (clamped to
    /// the last line).
    pub(crate) fn line_row(&self, line: usize) -> usize {
        self.line_rows[line.min(self.line_rows.len() - 1)]
    }

    /// Whether a fold hides `line`.
    pub(crate) fn is_hidden(&self, line: usize) -> bool {
        self.hiding_fold(line).is_some()
    }

    /// The fold hiding `line` (one of its lines after the first).
    pub(crate) fn hiding_fold(&self, line: usize) -> Option<FoldRange> {
        let at = self.folds.partition_point(|fold| fold.end < line);
        self.folds
            .get(at)
            .filter(|fold| fold.start < line && line <= fold.end)
            .copied()
    }

    /// The fold starting at `line`.
    #[cfg(test)]
    pub(crate) fn fold_at(&self, line: usize) -> Option<FoldRange> {
        let at = self.folds.partition_point(|fold| fold.start < line);
        self.folds
            .get(at)
            .filter(|fold| fold.start == line)
            .copied()
    }

    /// Whether `row` is the last display row of its buffer line.
    fn row_is_last_of_line(&self, row: usize) -> bool {
        is_last_of_line(&self.rows, row)
    }

    /// The part of display row `row`'s text that is laid out and drawn: all
    /// of it, or a very long row's first [`DRAWN_CHARS`] characters.
    pub(crate) fn drawn(&self, buffer: &Buffer, row: usize) -> Range<usize> {
        drawn_range(&self.fonts, buffer.rope(), &self.row(row).range)
    }

    /// The row's text as shown: tabs as spaces and replaced ranges left
    /// out, plus where those are, so the view turns buffer ranges (tokens,
    /// decorations, matches) into ranges of this string and puts the
    /// labels in.
    pub(crate) fn row_text(&self, buffer: &Buffer, row: usize) -> RowText {
        let range = self.drawn(buffer, row);
        let source = slice_text(buffer.rope(), range.clone());
        let mut text = String::with_capacity(source.len());
        let mut swaps = Vec::new();
        let mut labels = Vec::new();
        let mut faced = self.fonts.from(range.start);
        let mut x = 0.0;
        let include_end = range.end == self.row(row).range.end && self.row_is_last_of_line(row);
        for (at, unit, label) in units(&source, range.start, &self.fonts.replaced, include_end) {
            let buffer_range = range.start + at..range.start + at + unit.len();
            if let Some(label) = label {
                if !buffer_range.is_empty() {
                    let display = text.len();
                    swaps.push(Swap {
                        buffer: buffer_range.clone(),
                        display: display..display,
                    });
                }
                labels.push((buffer_range, label.item));
                x += label.width;
                continue;
            }
            let metrics = faced.at(buffer_range.start);
            let width = metrics.advance(unit, x);
            if unit == "\t" {
                // Spaces in the tab's font: the row's text draws them.
                let space = metrics.space();
                let spaces = if space > 0.0 {
                    (width / space).round().max(1.0) as usize
                } else {
                    metrics.tab_size.max(1) as usize
                };
                let display = text.len();
                text.extend(std::iter::repeat_n(' ', spaces));
                swaps.push(Swap {
                    buffer: buffer_range,
                    display: display..text.len(),
                });
            } else {
                text.push_str(unit);
            }
            x += width;
        }
        RowText {
            text,
            range,
            swaps,
            labels,
        }
    }

    /// The x of `offset` within its row (from the text's left edge: a
    /// continuation row's indent included).
    #[cfg(test)]
    pub(crate) fn x_of(&self, buffer: &Buffer, offset: usize) -> Points {
        self.locate(buffer, offset).1
    }

    /// The display row `offset` is on and its x there (see
    /// [`RowLayout::locate`]).
    pub(crate) fn locate(&self, buffer: &Buffer, offset: usize) -> (usize, Points) {
        let (row, offset) = self.place(buffer, offset);
        (row, self.x_in_row(buffer.rope(), row, offset))
    }

    /// The display row `offset` is on.
    pub(crate) fn row_of(&self, buffer: &Buffer, offset: usize) -> usize {
        self.place(buffer, offset).0
    }

    /// The display row `offset` is on and where it is in it: itself, or the
    /// row's end when a fold hides it.
    fn place(&self, buffer: &Buffer, offset: usize) -> (usize, usize) {
        let offset = buffer.clip(offset);
        let line = buffer.line_of(offset).min(self.line_rows.len() - 1);
        if let Some(fold) = self.hiding_fold(line) {
            let row = self.line_rows[fold.start];
            return (row, self.rows[row].range.end);
        }
        let first = self.line_rows[line];
        let count = self.rows[first..]
            .partition_point(|row| row.line == line)
            .max(1);
        let at = self.rows[first..first + count].partition_point(|row| row.range.start <= offset);
        (first + at.saturating_sub(1), offset)
    }

    /// The offset in display row `row` nearest to `x` (see
    /// [`RowLayout::offset_at`]); on whole Cells ([`Self::set_cells`]),
    /// before the grapheme `x` is in.
    pub(crate) fn offset_at(&self, buffer: &Buffer, row: usize, x: Points) -> usize {
        let index = row.min(self.rows.len() - 1);
        let row = &self.rows[index];
        let drawn = self.drawn(buffer, index);
        let text = slice_text(buffer.rope(), drawn.clone());
        let target = x.0 - row.indent.0;
        let mut faced = self.fonts.from(row.range.start);
        let mut cx = 0.0;
        let mut last = None;
        let include_end = drawn.end == row.range.end && self.row_is_last_of_line(index);
        // A label is one unit: a press is before or after it.
        for (at, unit, label) in units(&text, row.range.start, &self.fonts.replaced, include_end) {
            let width = match label {
                Some(label) => label.width,
                None => faced.advance(row.range.start + at, unit, cx),
            };
            let edge = if self.cells { width } else { width / 2.0 };
            if target < cx + edge {
                return row.range.start + at;
            }
            cx += width;
            last = Some(at);
        }
        // The end of a soft-wrapped row is where the next row starts: the
        // caret stays on this row before its last grapheme.
        let wraps = self
            .rows
            .get(index + 1)
            .is_some_and(|next| next.line == row.line && !next.first);
        match last {
            Some(at) if wraps => row.range.start + at,
            _ => drawn.end,
        }
    }

    /// The widest row (for the scroll width without soft wrap); rows not
    /// measured yet are measured now.
    pub(crate) fn widest_row(&self) -> Points {
        if let Some(widest) = self.widest.get() {
            return Points(widest);
        }
        let mut widths = self.widths.borrow_mut();
        let mut text = String::new();
        let mut widest = 0.0f32;
        let eager = self.rows.len() <= EAGER_ROWS;
        for (index, width) in widths.iter_mut().enumerate() {
            if width.is_nan() {
                if !eager {
                    // Measured once shown (`measure_rows`).
                    continue;
                }
                *width = measured_row(&self.fonts, &self.rows, &self.rope, index, &mut text);
            }
            widest = widest.max(*width);
        }
        self.widest.set(Some(widest));
        Points(widest)
    }

    /// Each row's cached width equals its text's measured width (its indent
    /// included), and `widest_row` agrees with the widest measured row
    /// (tests only).
    #[cfg(test)]
    pub(crate) fn assert_widths_measured(&self, buffer: &Buffer) {
        let mut widest = 0.0f32;
        {
            let widths = self.widths.borrow();
            let mut text = String::new();
            for (index, (row, &width)) in self.rows.iter().zip(widths.iter()).enumerate() {
                let measured =
                    measured_row(&self.fonts, &self.rows, buffer.rope(), index, &mut text);
                assert!(
                    (width - measured).abs() < 1e-3,
                    "{:?} of {text:?}: {width} wide, measures {measured}",
                    row.range
                );
                widest = widest.max(measured);
            }
        }
        let widest_row = self.widest_row().0;
        assert!(
            (widest_row - widest).abs() < 1e-3,
            "widest_row is {widest_row}, the widest measured row is {widest}"
        );
    }

    /// Measures rows `range` (those shown) of a text whose widths are
    /// measured as its rows show ([`EAGER_ROWS`]): the widest row grows
    /// with what was seen, as in editors that never read a long text whole.
    pub(crate) fn measure_rows(&self, range: Range<usize>) {
        if self.rows.len() <= EAGER_ROWS {
            return;
        }
        let mut widths = self.widths.borrow_mut();
        let mut text = String::new();
        let end = range.end.min(self.rows.len());
        for index in range.start.min(end)..end {
            let width = &mut widths[index];
            if !width.is_nan() {
                continue;
            }
            *width = measured_row(&self.fonts, &self.rows, &self.rope, index, &mut text);
            if let Some(widest) = self.widest.get()
                && *width > widest
            {
                self.widest.set(Some(*width));
            }
        }
    }

    /// The width of a space in the editor's font (selections past a line's
    /// end, indent guides).
    pub(crate) fn space_width(&self) -> Points {
        Points(self.fonts.base.space())
    }

    /// The width of `text` on one line from x 0, typed at byte `at`: in
    /// the font of the run around `at`, else the editor's. A run's ends do
    /// not take text typed there, as edits carry runs
    /// ([`Self::carry_runs`]).
    pub(crate) fn inserted_width(&self, at: usize, text: &str) -> Points {
        let runs = &self.fonts.runs;
        let metrics = runs
            .get(runs.partition_point(|r| r.range.end <= at))
            .filter(|r| r.range.start < at)
            .map_or(&self.fonts.base, |r| &self.fonts.faces[r.face].metrics);
        Points(metrics.run_width(text))
    }

    /// The font of the run around byte `at` (from its start on, before
    /// its end); `None`: the editor's.
    pub(crate) fn font_at(&self, at: usize) -> Option<&Font> {
        self.face_at(at).map(|face| &face.font)
    }

    /// The width of `text` on one line from x 0 in the font around byte
    /// `at` ([`Self::font_at`]).
    pub(crate) fn width_at(&self, at: usize, text: &str) -> Points {
        let metrics = self
            .face_at(at)
            .map_or(&self.fonts.base, |face| &face.metrics);
        Points(metrics.run_width(text))
    }

    fn face_at(&self, at: usize) -> Option<&Face> {
        let runs = &self.fonts.runs;
        runs.get(runs.partition_point(|r| r.range.end <= at))
            .filter(|r| r.range.start <= at)
            .map(|r| &self.fonts.faces[r.face])
    }

    /// A `RowLayout` over this map and `buffer`.
    pub(crate) fn layout<'a>(&'a self, buffer: &'a Buffer) -> impl RowLayout + 'a {
        MapLayout { map: self, buffer }
    }

    /// The x of `offset` (clamped to the row) in display row `row`, its
    /// indent included: a wrapped row's end is on it, where [`Self::locate`]
    /// puts the next row's start.
    pub(crate) fn x_in(&self, buffer: &Buffer, row: usize, offset: usize) -> Points {
        self.x_in_row(buffer.rope(), row, offset)
    }

    /// The x of `offset` (clamped to the row, and to what of it is drawn) in
    /// row `row`.
    fn x_in_row(&self, rope: &Rope, index: usize, offset: usize) -> Points {
        let row = &self.rows[index];
        let drawn = drawn_range(&self.fonts, rope, &row.range);
        let mut end = offset.clamp(drawn.start, drawn.end);
        // Inside a replaced range: at its label's start.
        let after = self.fonts.replaced.partition_point(|m| m.range.start < end);
        if let Some(m) = after.checked_sub(1).map(|i| &self.fonts.replaced[i])
            && m.range.end > end
        {
            end = m.range.start.max(row.range.start);
        }
        let end = end.min(rope.len_bytes());
        let start = row.range.start.min(end);
        if end - start > LONG_ROW
            && let Some(x) = self.x_in_long_row(rope, index, drawn, end)
        {
            return Points(row.indent.0 + x);
        }
        let text = slice_text(rope, start..end);
        Points(row.indent.0 + self.fonts.run_width(start, &text))
    }

    /// The x of `offset` in row `row` (its indent left out), whose `drawn`
    /// text is long, from the x's kept of it; `None` when no unit starts
    /// there.
    #[cold]
    fn x_in_long_row(
        &self,
        rope: &Rope,
        row: usize,
        drawn: Range<usize>,
        offset: usize,
    ) -> Option<f32> {
        let mut long = self.long_row.borrow_mut();
        if long.row != row || long.starts.is_empty() {
            long.row = row;
            long.starts.clear();
            let text = slice_text(rope, drawn.clone());
            let mut faced = self.fonts.from(drawn.start);
            let mut x = 0.0;
            for (at, unit, label) in units(&text, drawn.start, &self.fonts.replaced, false) {
                let at = drawn.start + at;
                long.starts.push((at, x));
                x += match label {
                    Some(label) => label.width,
                    None => faced.advance(at, unit, x),
                };
            }
            long.starts.push((drawn.end, x));
        }
        let starts = &long.starts;
        // The first of the units starting there: a label between two
        // characters comes after the offset it is at.
        let at = starts.partition_point(|(start, _)| *start < offset);
        let (start, x) = *starts.get(at)?;
        (start == offset).then_some(x)
    }

    /// The whitespace display row `row` shows (`showWhitespaces`): each run
    /// of spaces and each tab, where it starts (the row's indent included)
    /// and how wide it is.
    pub(crate) fn whitespace(&self, buffer: &Buffer, row: usize) -> Vec<Whitespace> {
        let info = self.row(row);
        let drawn = self.drawn(buffer, row);
        let text = slice_text(buffer.rope(), drawn.clone());
        let mut out: Vec<Whitespace> = Vec::new();
        let mut x = 0.0;
        // The previous grapheme was a space: a space extends its run.
        let mut after_space = false;
        let mut faced = self.fonts.from(info.range.start);
        let include_end = drawn.end == info.range.end && self.row_is_last_of_line(row);
        for (at, unit, label) in units(&text, info.range.start, &self.fonts.replaced, include_end) {
            if let Some(label) = label {
                after_space = false;
                x += label.width;
                continue;
            }
            let grapheme = unit;
            let start = info.range.start + at;
            let width = faced.advance(start, grapheme, x);
            match grapheme {
                " " => match out.last_mut() {
                    Some(run) if after_space => {
                        run.width = Points(run.width.0 + width);
                        run.count += 1;
                    }
                    _ => out.push(Whitespace {
                        start,
                        x: Points(info.indent.0 + x),
                        width: Points(width),
                        count: 1,
                        tab: false,
                    }),
                },
                "\t" => out.push(Whitespace {
                    start,
                    x: Points(info.indent.0 + x),
                    width: Points(width),
                    count: 1,
                    tab: true,
                }),
                _ => {}
            }
            after_space = grapheme == " ";
            x += width;
        }
        out
    }
}

/// A run of spaces or a tab of a row ([`DisplayMap::whitespace`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Whitespace {
    /// Its first byte in the buffer.
    pub(crate) start: usize,
    /// Where it starts, from the text's left edge.
    pub(crate) x: Points,
    /// How wide it is.
    pub(crate) width: Points,
    /// How many spaces (1 for a tab).
    pub(crate) count: usize,
    /// It is a tab.
    pub(crate) tab: bool,
}

/// A row's text as shown, and how its offsets map to the buffer's.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RowText {
    /// The text: the row's, with every tab as spaces and without its
    /// replaced ranges.
    pub(crate) text: String,
    /// The buffer range the row shows ([`DisplayMap::drawn`]).
    pub(crate) range: Range<usize>,
    /// The tabs and replaced ranges, in order: the only text whose
    /// display length differs.
    swaps: Vec<Swap>,
    /// The replaced ranges, in order, and their decorations (indexes into
    /// the editor's decorations).
    pub(crate) labels: Vec<(Range<usize>, usize)>,
}

/// A tab of a row and the spaces it shows as, or a replaced range and the
/// empty place its label is at.
#[derive(Debug, Clone, PartialEq)]
struct Swap {
    /// Its bytes in the buffer.
    buffer: Range<usize>,
    /// Its place in the row's text.
    display: Range<usize>,
}

impl RowText {
    /// `buffer_range` as a range of [`Self::text`], clamped to the row.
    pub(crate) fn display_range(&self, buffer_range: Range<usize>) -> Range<usize> {
        let start = self.display_offset(buffer_range.start);
        let end = self.display_offset(buffer_range.end);
        start..end.max(start)
    }

    /// Buffer offset `offset` as an offset of [`Self::text`], clamped to
    /// the row (inside a replaced range: where its label is).
    pub(crate) fn display_offset(&self, offset: usize) -> usize {
        let offset = offset.clamp(self.range.start, self.range.end);
        let before = self
            .swaps
            .partition_point(|swap| swap.buffer.start < offset);
        match before.checked_sub(1).map(|i| &self.swaps[i]) {
            None => offset - self.range.start,
            Some(swap) if offset < swap.buffer.end => swap.display.start,
            Some(swap) => swap.display.end + (offset - swap.buffer.end),
        }
    }

    /// Offset `display` of [`Self::text`] as a buffer offset (inside a
    /// tab's spaces: the tab's start; at a label: the start of its range).
    #[cfg(test)]
    pub(crate) fn buffer_offset(&self, display: usize) -> usize {
        let display = display.min(self.text.len());
        let before = self
            .swaps
            .partition_point(|swap| swap.display.start < display);
        match before.checked_sub(1).map(|i| &self.swaps[i]) {
            None => self.range.start + display,
            Some(swap) if display < swap.display.end => swap.buffer.start,
            Some(swap) => swap.buffer.end + (display - swap.display.end),
        }
        .min(self.range.end)
    }
}

/// [`RowLayout`] over a display map and the buffer it laid out.
struct MapLayout<'a> {
    map: &'a DisplayMap,
    buffer: &'a Buffer,
}

impl RowLayout for MapLayout<'_> {
    fn row_count(&self) -> usize {
        self.map.row_count()
    }

    fn locate(&self, offset: usize) -> (usize, Points) {
        self.map.locate(self.buffer, offset)
    }

    fn offset_at(&self, row: usize, x: Points) -> usize {
        self.map.offset_at(self.buffer, row, x)
    }

    fn row_range(&self, row: usize) -> Range<usize> {
        self.map.row(row).range.clone()
    }

    fn paged(&self, row: usize, rows: isize) -> isize {
        self.map.paged(row, rows)
    }
}

/// What laying out lines makes.
#[derive(Default)]
struct Laid {
    rows: Vec<Row>,
    widths: Vec<f32>,
    line_rows: Vec<usize>,
}

/// Lays out `lines` (starting at byte `start`) of `rope` into `out`, the
/// rows numbered from `row_base`; `folds` are those starting among `lines`.
#[allow(clippy::too_many_arguments)]
fn layout_lines(
    fonts: &Fonts,
    wrap: Option<Points>,
    rope: &Rope,
    lines: Range<usize>,
    start: usize,
    folds: &[FoldRange],
    row_base: usize,
    out: &mut Laid,
    scratch: &mut String,
) {
    if lines.is_empty() {
        return;
    }
    let mut iter = LineRanges::new(rope, start);
    let mut folds = folds.iter().copied().peekable();
    let mut line = lines.start;
    while line < lines.end {
        let Some(range) = iter.next() else { break };
        let row = row_base + out.rows.len();
        out.line_rows.push(row);
        while folds.peek().is_some_and(|fold| fold.start < line) {
            folds.next();
        }
        if let Some(fold) = folds.next_if(|fold| fold.start == line) {
            // A fold shows its first line as one row; its other lines
            // have none.
            out.rows.push(Row {
                line,
                range,
                first: true,
                indent: Points::ZERO,
            });
            out.widths.push(f32::NAN);
            let last = fold.end.min(lines.end - 1);
            for _ in line + 1..=last {
                if iter.next().is_none() {
                    break;
                }
                out.line_rows.push(row);
            }
            line = last + 1;
            continue;
        }
        match wrap {
            None => {
                out.rows.push(Row {
                    line,
                    range,
                    first: true,
                    indent: Points::ZERO,
                });
                out.widths.push(f32::NAN);
            }
            Some(width) => {
                read_into(rope, range.clone(), scratch);
                let start = range.start;
                wrap_line(fonts, width, line, start, scratch, 0, &mut |_| false, out);
            }
        }
        line += 1;
    }
}

/// Whether `row` is the last of `rows` that shows its line.
fn is_last_of_line(rows: &[Row], row: usize) -> bool {
    rows.get(row + 1).is_none_or(|next| next.first)
}

/// The width of row `index` of `rows`, laid out from `rope`: its indent, its
/// text as drawn and the mark after a cut. `text` is reused.
fn measured_row(fonts: &Fonts, rows: &[Row], rope: &Rope, index: usize, text: &mut String) -> f32 {
    let row = &rows[index];
    let drawn = drawn_range(fonts, rope, &row.range);
    let whole = drawn.end == row.range.end;
    read_into(rope, drawn, text);
    let include_end = whole && is_last_of_line(rows, index);
    let width = row.indent.0 + fonts.row_width(row.range.start, text, include_end);
    match whole {
        true => width,
        false => width + fonts.base.run_width(CUT_MARK),
    }
}

/// The part of a row's `range` that is laid out and drawn
/// ([`DisplayMap::drawn`]).
fn drawn_range(fonts: &Fonts, rope: &Rope, range: &Range<usize>) -> Range<usize> {
    if range.len() <= DRAWN_CHARS {
        return range.clone();
    }
    range.start..cut_of(fonts, rope, range)
}

/// Where a row of more than [`DRAWN_CHARS`] bytes is cut, or its end: after
/// that many characters as shown, between graphemes. A replaced range is one
/// of them, its label, however long its text is.
#[cold]
fn cut_of(fonts: &Fonts, rope: &Rope, range: &Range<usize>) -> usize {
    /// How far a grapheme's start is looked for.
    const REACH: usize = 64;
    let end = range.end.min(rope.len_bytes());
    let labels = &fonts.replaced;
    let labels = &labels[labels.partition_point(|m| m.range.start < range.start)..];
    // The text after the labels passed, and how much of it is drawn.
    let mut from = rope.byte_to_char(range.start.min(end));
    let mut left = DRAWN_CHARS;
    for label in labels.iter().take_while(|m| m.range.end <= end) {
        let before = rope.byte_to_char(label.range.start) - from;
        if before >= left {
            break;
        }
        left -= before + 1;
        from = rope.byte_to_char(label.range.end);
    }
    let last = rope.byte_to_char(end);
    let at = from + left;
    if at >= last {
        return range.end;
    }
    let cut = rope.char_to_byte(at);
    let near = rope.char_to_byte(at.saturating_sub(REACH).max(from));
    let around = slice_text(rope, near..rope.char_to_byte((at + REACH).min(last)));
    around
        .grapheme_indices(true)
        .map(|(offset, _)| near + offset)
        .take_while(|&offset| offset <= cut)
        .last()
        .filter(|&offset| offset > near)
        .unwrap_or(cut)
}

/// What `changes` replaced, as a range of the text after them; `None` for no
/// change.
fn changed_range(changes: &[Change]) -> Option<Range<usize>> {
    let mut all: Option<Range<usize>> = None;
    for change in changes {
        let Range { start, end } = change.range;
        let new_end = start + change.new_len;
        all = Some(match all {
            None => start..new_end,
            Some(all) if all.end <= start => all.start..new_end,
            Some(all) => {
                let moved = match all.end >= end {
                    true => all.end - (end - start) + change.new_len,
                    false => new_end,
                };
                all.start.min(start)..moved
            }
        });
    }
    all
}

/// The bytes of the blanks `line` starts with.
fn leading_blanks(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

/// The lines of a rope from a line's start on, as byte ranges without
/// their `\n`: the buffer's lines, which end at `\n` only (ropey's line
/// index also counts U+2028 and others).
struct LineRanges<'a> {
    chunks: ropey::iter::Chunks<'a>,
    chunk: &'a str,
    chunk_start: usize,
    at: usize,
    finished: bool,
}

impl<'a> LineRanges<'a> {
    fn new(rope: &'a Rope, start: usize) -> LineRanges<'a> {
        let start = start.min(rope.len_bytes());
        let (mut chunks, chunk_start, _, _) = rope.chunks_at_byte(start);
        let (chunk, chunk_start) = match chunks.next() {
            Some(chunk) => (chunk, chunk_start),
            None => ("", start),
        };
        LineRanges {
            chunks,
            chunk,
            chunk_start,
            at: start,
            finished: false,
        }
    }
}

impl Iterator for LineRanges<'_> {
    type Item = Range<usize>;

    fn next(&mut self) -> Option<Range<usize>> {
        if self.finished {
            return None;
        }
        let start = self.at;
        loop {
            let local = self.at - self.chunk_start;
            if let Some(i) = self.chunk[local..].find('\n') {
                let end = self.at + i;
                self.at = end + 1;
                return Some(start..end);
            }
            self.at = self.chunk_start + self.chunk.len();
            match self.chunks.next() {
                Some(chunk) => {
                    self.chunk_start = self.at;
                    self.chunk = chunk;
                }
                None => {
                    self.finished = true;
                    return Some(start..self.at);
                }
            }
        }
    }
}

/// Soft-wraps one line (`text`, at byte `start` of the text) at `width`:
/// at the last break opportunity when the row would overflow, else between
/// graphemes. Between two ASCII chars the opportunity is after whitespace,
/// so code wraps between its tokens and an operator (`->`, `!=`) or a path
/// stays whole; next to any other char it is Unicode's (UAX #14), so rows
/// break between CJK characters, but not before closing punctuation or
/// after opening punctuation. Whitespace never wraps (it hangs past the
/// edge), a row never ends inside a grapheme, and a replaced range never
/// splits (its label is one unit, broken around as an object replacement
/// character, [`last_break`]). Continuation rows start at the line's
/// indentation unless that is over half the width.
///
/// The rows are laid out from the one starting `from` bytes into the line (0:
/// all of them) until `stop` says so of the start of the next.
#[allow(clippy::too_many_arguments)]
fn wrap_line(
    fonts: &Fonts,
    width: Points,
    line: usize,
    start: usize,
    text: &str,
    from: usize,
    stop: &mut dyn FnMut(usize) -> bool,
    out: &mut Laid,
) {
    if text.is_ascii() {
        wrap::<true>(fonts, width, line, start, text, from, stop, out);
    } else {
        wrap::<false>(fonts, width, line, start, text, from, stop, out);
    }
}

/// [`wrap_line`] for an ASCII line (`ASCII`) or another: a copy each, so
/// the loop over an ASCII line's graphemes carries nothing of the search
/// other lines need.
#[allow(clippy::too_many_arguments)]
fn wrap<const ASCII: bool>(
    fonts: &Fonts,
    width: Points,
    line: usize,
    start: usize,
    text: &str,
    from: usize,
    stop: &mut dyn FnMut(usize) -> bool,
    out: &mut Laid,
) {
    let width = width.0.max(1.0);
    let lead = leading_blanks(text);
    let lead_width = fonts.run_width(start, &text[..lead]);
    let mut faced = fonts.from(start + from);
    let indent = if lead_width > width / 2.0 {
        0.0
    } else {
        lead_width
    };
    let mut push = |range: Range<usize>, row_indent: f32, row_width: f32| {
        out.rows.push(Row {
            line,
            first: range.start == 0,
            range: start + range.start..start + range.end,
            indent: Points(row_indent),
        });
        out.widths.push(row_indent + row_width);
    };

    let mut row_start = from;
    let mut row_indent = if from == 0 { 0.0 } else { indent };
    let mut available = width - row_indent;
    let mut x = 0.0;
    let ascii = ASCII;
    // An ASCII line's last break opportunity: after the last whitespace, and
    // the x there. Other lines look for theirs when a row overflows
    // ([`last_break`]): most lines fit, and pay nothing for it.
    let mut break_at: Option<(usize, f32)> = None;
    let mut at_offset = from;
    let mut at_start_x = 0.0;
    for (at, unit, label) in Units::new(&text[from..], ascii, start + from, &fonts.replaced, true) {
        let at = from + at;
        if at != at_offset {
            at_offset = at;
            at_start_x = x;
        }
        let blank = label.is_none() && unit.chars().all(char::is_whitespace);
        let advance = match label {
            Some(label) => label.width,
            None => faced.advance(start + at, unit, x),
        };
        // `at < text.len()` keeps end-of-line empty-range labels on the last
        // visual row: they never soft-wrap, so a long EOL label overflows the
        // wrap width and triggers horizontal scroll.
        while !blank && at > row_start && at < text.len() && x + advance > available {
            let found = if ascii {
                break_at.filter(|&(offset, _)| offset > row_start)
            } else {
                overflow_break(fonts, start, text, row_start, lead, at, at_start_x)
            };
            let (end, end_x) = found.unwrap_or((at, at_start_x));
            push(row_start..end, row_indent, end_x);
            if stop(end) {
                return;
            }
            // The new row starts at `end`: what lies before `at` moves
            // along, and a tab among it advances from the new start.
            let moved = &text[end..at];
            let moved_x = if moved.contains('\t') {
                moved_width(fonts, start + end, moved)
            } else {
                at_start_x - end_x
            };
            // Empty-range labels already accumulated at `at` move with `at`.
            x = moved_x + (x - at_start_x);
            at_start_x = moved_x;
            row_start = end;
            row_indent = indent;
            available = width - indent;
            break_at = None;
        }
        x += advance;
        // The indentation is no place to break: a row of only it is no use.
        if ascii && blank && at + unit.len() > lead {
            break_at = Some((at + unit.len(), x));
        }
    }
    push(row_start..text.len(), row_indent, x);
}

/// The width of `text` (at byte `start` of the text) moved to a new row
/// with a tab among it: rare, so kept out of [`wrap_line`]'s loop.
#[cold]
#[inline(never)]
fn moved_width(fonts: &Fonts, start: usize, text: &str) -> f32 {
    fonts.run_width(start, text)
}

/// Where the overflowing row from `row_start` of a non-ASCII line breaks
/// ([`last_break`]), and the x there ([`x_before`]). Kept out of
/// [`wrap_line`]'s loop: it runs once per row, the loop once per grapheme.
#[cold]
#[inline(never)]
fn overflow_break(
    fonts: &Fonts,
    start: usize,
    text: &str,
    row_start: usize,
    lead: usize,
    at: usize,
    x: f32,
) -> Option<(usize, f32)> {
    last_break(text, start, &fonts.replaced, row_start, lead, at).map(|offset| {
        (
            offset,
            x_before(fonts, start, text, row_start, offset, at, x),
        )
    })
}

/// The last break opportunity of the row from `row_start` of a line's
/// `text` (at byte `start` of the text) after it and `lead` and at or
/// before `at` (a unit's offset), by the offset of the char after it.
/// Between two ASCII chars it is after whitespace; elsewhere it is UAX
/// #14's, at a grapheme boundary. A replaced range (`replaced`, the map's)
/// is one unit, never broken inside: around it UAX #14 breaks as around an
/// object replacement character (U+FFFC), unless the chars on both sides
/// are ASCII (its text's first or last char counting), where the ASCII
/// rule holds and a label never counts as whitespace. So a label in code
/// keeps its neighbours as the text it replaces did, and one among CJK
/// text breaks like a character there.
fn last_break(
    text: &str,
    start: usize,
    replaced: &[Replaced],
    row_start: usize,
    lead: usize,
    at: usize,
) -> Option<usize> {
    let floor = row_start.max(lead);
    // The labels starting in the line up to `at`, whole in it (as `units`
    // shows them), from the last.
    let first = replaced.partition_point(|m| m.range.start < start);
    let last = replaced.partition_point(|m| m.range.start <= start + at);
    let mut labels = replaced[first..last]
        .iter()
        .filter(|m| m.range.end <= start + text.len())
        .map(|m| m.range.start - start..m.range.end - start)
        .rev()
        .peekable();
    let mut bound = at;
    let mut inclusive = true;
    // A replacing label starting at `at`: the break before it is its own.
    if let Some(label) = labels.next_if(|label| label.start == at && !label.is_empty()) {
        if at > floor && breaks_before_label(text, label) {
            return Some(at);
        }
        inclusive = false;
    }
    // Inline (empty-range) labels at `at` bound `units`'s grapheme runs
    // without replacing text or suppressing breaks at `at`.
    while labels.next_if(|label| label.start == at).is_some() {}
    // Most rows of CJK text overflow between two ideographs, a break that
    // needs no context: UAX #14 always breaks between them, and they never
    // share a grapheme.
    if inclusive
        && at > floor
        && labels.peek().is_none_or(|label| label.end < at)
        && between_ideographs(text, at)
    {
        return Some(at);
    }
    loop {
        // The text between the label before `bound` and `bound`, its
        // context starting after that label: after an object replacement
        // character, UAX #14 goes on as from the start of a text.
        let label = labels.next();
        let context = label.as_ref().map_or(0, |label| label.end);
        if let Some(offset) = text_break(text, row_start, context, floor, bound, inclusive) {
            return Some(offset);
        }
        let label = label?;
        if label.end <= floor {
            return None;
        }
        if label.is_empty() {
            inclusive = inclusive || label.end < bound;
            bound = label.start;
            while labels
                .next_if(|l| l.start == bound && l.is_empty())
                .is_some()
            {}
            continue;
        }
        if (inclusive || label.end < bound) && breaks_after_label(text, label.clone()) {
            return Some(label.end);
        }
        if label.start > floor && breaks_before_label(text, label.clone()) {
            return Some(label.start);
        }
        bound = label.start;
        inclusive = false;
        if bound <= floor {
            return None;
        }
    }
}

/// Whether the chars on both sides of `at` in `text` are ideographic
/// (UAX #14's ID class: CJK ideographs, kana, most emoji).
fn between_ideographs(text: &str, at: usize) -> bool {
    use unicode_linebreak::{BreakClass, break_property};
    let ideographic =
        |c: Option<char>| c.is_some_and(|c| break_property(c as u32) == BreakClass::Ideographic);
    ideographic(text[..at].chars().next_back()) && ideographic(text[at..].chars().next())
}

/// Whether a row may break before the label of `label` (a range of
/// `text`): as before an object replacement character, unless the chars
/// on both sides are ASCII, where only whitespace before it allows one.
fn breaks_before_label(text: &str, label: Range<usize>) -> bool {
    use unicode_linebreak::{BreakClass, break_property};
    let before = &text[..label.start];
    let (Some(prev), Some(first)) = (before.chars().next_back(), text[label].chars().next()) else {
        return false;
    };
    if prev.is_ascii() && first.is_ascii() {
        return prev.is_whitespace();
    }
    // A combining mark has its base's class; after spaces, an opening
    // punctuation before them still holds the break.
    let class = |c: char| break_property(c as u32);
    let mut chars = before
        .chars()
        .rev()
        .skip_while(|&c| class(c) == BreakClass::CombiningMark);
    let Some(prev) = chars.next() else {
        return true;
    };
    match class(prev) {
        BreakClass::Space => chars
            .find(|&c| class(c) != BreakClass::Space)
            .is_none_or(|c| class(c) != BreakClass::OpenPunctuation),
        BreakClass::OpenPunctuation
        | BreakClass::Quotation
        | BreakClass::NonBreakingGlue
        | BreakClass::WordJoiner
        | BreakClass::ZeroWidthJoiner
        | BreakClass::Before => false,
        _ => true,
    }
}

/// Whether a row may break after the label of `label` (a range of `text`):
/// as after an object replacement character, unless the chars on both
/// sides are ASCII (a label is no whitespace).
fn breaks_after_label(text: &str, label: Range<usize>) -> bool {
    use unicode_linebreak::{BreakClass, break_property};
    let (Some(last), Some(next)) = (
        text[label.clone()].chars().next_back(),
        text[label.end..].chars().next(),
    ) else {
        return false;
    };
    if last.is_ascii() && next.is_ascii() {
        return false;
    }
    !matches!(
        break_property(next as u32),
        BreakClass::ClosePunctuation
            | BreakClass::CloseParenthesis
            | BreakClass::Exclamation
            | BreakClass::InfixSeparator
            | BreakClass::Symbol
            | BreakClass::Space
            | BreakClass::After
            | BreakClass::Hyphen
            | BreakClass::NonStarter
            | BreakClass::ConditionalJapaneseStarter
            | BreakClass::NonBreakingGlue
            | BreakClass::WordJoiner
            | BreakClass::ZeroWidthSpace
            | BreakClass::CombiningMark
            | BreakClass::ZeroWidthJoiner
            | BreakClass::Quotation
            | BreakClass::Inseparable
    )
}

/// The x of `offset` in the row from `row_start` of a line's `text` (at
/// byte `start` of the text), the x of `at` (after `offset`) being `x`:
/// back from `x` by the units between, each in its font (a label as wide
/// as it is), or, as a tab's advance depends on where it starts, along the
/// row.
fn x_before(
    fonts: &Fonts,
    start: usize,
    text: &str,
    row_start: usize,
    offset: usize,
    at: usize,
    x: f32,
) -> f32 {
    let between = &text[offset..at];
    if between.contains('\t') {
        return fonts.run_width(start + row_start, &text[row_start..offset]);
    }
    let mut faced = fonts.from(start + offset);
    x - units(between, start + offset, &fonts.replaced, false)
        .map(|(i, unit, label)| match label {
            Some(label) => label.width,
            None => faced.at(start + offset + i).width(unit),
        })
        .sum::<f32>()
}

/// Widths in the editor's font, measured once per char (or grapheme of
/// several chars) and cached.
struct Metrics {
    measure: Rc<dyn Fn(&str) -> Points>,
    tab_size: u32,
    /// ASCII widths by byte, NaN until measured: no hashing on the common
    /// path.
    ascii: [Cell<f32>; 128],
    chars: RefCell<FxHashMap<char, f32>>,
    clusters: RefCell<FxHashMap<Box<str>, f32>>,
}

impl Metrics {
    fn new(measure: Rc<dyn Fn(&str) -> Points>, tab_size: u32) -> Metrics {
        Metrics {
            measure,
            tab_size,
            ascii: std::array::from_fn(|_| Cell::new(f32::NAN)),
            chars: RefCell::default(),
            clusters: RefCell::default(),
        }
    }

    /// The width of one grapheme (not a tab).
    fn width(&self, grapheme: &str) -> f32 {
        let bytes = grapheme.as_bytes();
        if let [byte] = bytes
            && *byte < 128
        {
            let cell = &self.ascii[*byte as usize];
            let width = cell.get();
            if !width.is_nan() {
                return width;
            }
            let width = (self.measure)(grapheme).0;
            cell.set(width);
            return width;
        }
        let mut chars = grapheme.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            if let Some(&width) = self.chars.borrow().get(&c) {
                return width;
            }
            let width = (self.measure)(grapheme).0;
            self.chars.borrow_mut().insert(c, width);
            return width;
        }
        if let Some(&width) = self.clusters.borrow().get(grapheme) {
            return width;
        }
        let width = (self.measure)(grapheme).0;
        self.clusters.borrow_mut().insert(grapheme.into(), width);
        width
    }

    fn space(&self) -> f32 {
        self.width(" ")
    }

    /// How far `grapheme` at `x` advances: a tab to the next stop.
    fn advance(&self, grapheme: &str, x: f32) -> f32 {
        if grapheme != "\t" {
            return self.width(grapheme);
        }
        let stop = self.space() * self.tab_size.max(1) as f32;
        if stop <= 0.0 {
            return 0.0;
        }
        // The epsilon keeps an x a rounding error short of a stop at it.
        let next = ((x / stop + 1e-4).floor() + 1.0) * stop;
        next - x
    }

    /// The width of `text` from x 0.
    fn run_width(&self, text: &str) -> f32 {
        let mut x = 0.0;
        for (_, grapheme) in graphemes(text) {
            x += self.advance(grapheme, x);
        }
        x
    }
}

/// The fonts the text is measured in: the editor's, and those the app's
/// decorations set on stretches of it.
struct Fonts {
    /// The editor's font.
    base: Metrics,
    /// The decorations' fonts ([`FontRun::face`]).
    faces: Vec<Face>,
    /// The stretches in them: sorted, not overlapping, none empty.
    runs: Vec<FontRun>,
    /// The ranges shown as their labels (sorted, not overlapping, each on
    /// one line), each one unit as wide as its label.
    replaced: Vec<Replaced>,
}

/// A decoration's font and its widths.
struct Face {
    font: Font,
    metrics: Metrics,
}

impl Face {
    /// The height of a row with text in it: the editor's row height
    /// grown as the font is ([`super::state::face_font`]).
    fn height(&self) -> f32 {
        self.font.line_height.0
    }
}

impl Fonts {
    /// The fonts of the text from byte `at` on, asked in order.
    fn from(&self, at: usize) -> Faced<'_> {
        let run = if self.runs.is_empty() {
            0
        } else {
            self.runs.partition_point(|r| r.range.end <= at)
        };
        Faced { fonts: self, run }
    }

    /// The width of `text`, at byte `start` of the text, from x 0: its
    /// replaced ranges as wide as their labels (excluding empty-range labels
    /// at `start + text.len()`).
    fn run_width(&self, start: usize, text: &str) -> f32 {
        self.row_width(start, text, false)
    }

    /// The width of `text`, at byte `start` of the text, from x 0,
    /// optionally including empty-range labels at `start + text.len()`.
    fn row_width(&self, start: usize, text: &str, include_end: bool) -> f32 {
        if self.runs.is_empty() && self.replaced.is_empty() {
            return self.base.run_width(text);
        }
        let mut faced = self.from(start);
        let mut x = 0.0;
        for (at, unit, label) in units(text, start, &self.replaced, include_end) {
            x += match label {
                Some(label) => label.width,
                None => faced.advance(start + at, unit, x),
            };
        }
        x
    }

    /// The height of `row`: the tallest of its fonts', at least a line
    /// height. `run` is the first run that can reach it (runs before it end
    /// before the row), and stays the first that can reach a later row.
    fn row_height(&self, row: &Row, run: &mut usize, line_height: f32) -> f32 {
        let start = row.range.start;
        // An empty row is in the run around its place.
        let end = row.range.end.max(start + 1);
        while *run < self.runs.len() && self.runs[*run].range.end <= start {
            *run += 1;
        }
        self.runs[*run..]
            .iter()
            .take_while(|r| r.range.start < end)
            .map(|r| self.faces[r.face].height())
            .fold(line_height, f32::max)
    }

    /// The tops of `rows` (in order) from `y`, and the bottom of the last.
    fn tops_of(&self, rows: &[Row], y: f32, line_height: f32) -> (f32, Vec<f32>) {
        let mut tops = Vec::with_capacity(rows.len() + 1);
        let start = rows.first().map_or(0, |r| r.range.start);
        let mut run = self.runs.partition_point(|r| r.range.end <= start);
        let mut y = y;
        for row in rows {
            tops.push(y);
            y += self.row_height(row, &mut run, line_height);
        }
        (y, tops)
    }
}

/// The fonts along a text ([`Fonts::from`]).
struct Faced<'a> {
    fonts: &'a Fonts,
    /// The first run not ended at the last byte asked.
    run: usize,
}

impl<'a> Faced<'a> {
    /// The widths of the text at byte `at` (at or after the last asked).
    fn at(&mut self, at: usize) -> &'a Metrics {
        let runs = &self.fonts.runs;
        while self.run < runs.len() && runs[self.run].range.end <= at {
            self.run += 1;
        }
        match runs.get(self.run) {
            Some(run) if run.range.start <= at => &self.fonts.faces[run.face].metrics,
            _ => &self.fonts.base,
        }
    }

    /// How far `grapheme` at byte `at` and `x` advances.
    fn advance(&mut self, at: usize, grapheme: &str, x: f32) -> f32 {
        self.at(at).advance(grapheme, x)
    }
}

/// The bytes whose font differs between `old` runs (their fonts
/// `old_fonts`) and the runs of `fonts`; `None` when none does.
fn changed_bytes(old: &[FontRun], old_fonts: &[Font], fonts: &Fonts) -> Option<Range<usize>> {
    let new = &fonts.runs;
    let same = |a: &FontRun, b: &FontRun| {
        a.range == b.range && old_fonts[a.face] == fonts.faces[b.face].font
    };
    let prefix = old.iter().zip(new).take_while(|(a, b)| same(a, b)).count();
    if prefix == old.len() && prefix == new.len() {
        return None;
    }
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| same(a, b))
        .count();
    old[prefix..old.len() - suffix]
        .iter()
        .chain(&new[prefix..new.len() - suffix])
        .map(|r| r.range.clone())
        .reduce(|a, b| a.start.min(b.start)..a.end.max(b.end))
}

/// The graphemes of `text` with their byte offsets; ASCII text (where each
/// byte is one) skips segmentation.
fn graphemes(text: &str) -> Graphemes<'_> {
    Graphemes::new(text, text.is_ascii())
}

impl<'a> Graphemes<'a> {
    /// The graphemes of `text`, known to be ASCII or not.
    fn new(text: &'a str, ascii: bool) -> Self {
        if ascii {
            Graphemes::Ascii(text, 0)
        } else {
            Graphemes::Unicode(text.grapheme_indices(true))
        }
    }
}

enum Graphemes<'a> {
    Ascii(&'a str, usize),
    Unicode(GraphemeIndices<'a>),
}

impl<'a> Iterator for Graphemes<'a> {
    type Item = (usize, &'a str);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Graphemes::Ascii(text, at) => {
                let start = *at;
                if start >= text.len() {
                    return None;
                }
                *at += 1;
                Some((start, &text[start..start + 1]))
            }
            Graphemes::Unicode(inner) => inner.next(),
        }
    }
}

/// The units of `text` (at byte `base` of the buffer), with their byte
/// offsets in it: each of the map's non-overlapping labels lying wholly
/// in it as one unit, and the graphemes of the text between labels.
pub(crate) fn units<'a>(
    text: &'a str,
    base: usize,
    replaced: &'a [Replaced],
    include_end: bool,
) -> Units<'a> {
    Units::new(text, text.is_ascii(), base, replaced, include_end)
}

pub(crate) struct Units<'a> {
    text: &'a str,
    base: usize,
    ascii: bool,
    /// Labels can start or end between scalars of one grapheme. Segment
    /// only the visible text between them so each byte belongs to one unit.
    run_start: usize,
    graphemes: Graphemes<'a>,
    replaced: &'a [Replaced],
}

impl<'a> Units<'a> {
    /// [`units`] of `text`, known to be ASCII or not.
    fn new(
        text: &'a str,
        ascii: bool,
        base: usize,
        replaced: &'a [Replaced],
        include_end: bool,
    ) -> Self {
        let from = replaced.partition_point(|m| m.range.start < base);
        let replaced = &replaced[from..];
        // The map's ranges do not overlap, so their ends are sorted too.
        // Inline labels at a wrap belong to the following row.
        let end = base + text.len();
        let to = replaced
            .partition_point(|m| m.range.end <= end && (include_end || m.range.start < end));
        let replaced = &replaced[..to];
        let first = replaced
            .first()
            .map_or(text.len(), |m| m.range.start - base);
        Units {
            text,
            base,
            ascii,
            run_start: 0,
            graphemes: Graphemes::new(&text[..first], ascii),
            replaced,
        }
    }
}

impl<'a> Iterator for Units<'a> {
    type Item = (usize, &'a str, Option<Label>);

    fn next(&mut self) -> Option<Self::Item> {
        if let Some((at, grapheme)) = self.graphemes.next() {
            return Some((self.run_start + at, grapheme, None));
        }
        let (label, rest) = self.replaced.split_first()?;
        self.replaced = rest;
        let at = label.range.start - self.base;
        self.run_start = label.range.end - self.base;
        let end = rest
            .first()
            .map_or(self.text.len(), |m| m.range.start - self.base);
        self.graphemes = Graphemes::new(&self.text[self.run_start..end], self.ascii);
        Some((at, &self.text[at..self.run_start], Some(label.item)))
    }
}

/// Where a block above (`above`) or below `line` is anchored: the line's
/// start or its end.
fn anchor_of(buffer: &Buffer, line: usize, above: bool) -> usize {
    match above {
        true => buffer.line_start(line),
        false => buffer.line_end(line),
    }
}

/// The text of `range` of `rope`.
fn slice_text(rope: &Rope, range: Range<usize>) -> String {
    let end = range.end.min(rope.len_bytes());
    let start = range.start.min(end);
    let mut text = String::with_capacity(end - start);
    read_into(rope, start..end, &mut text);
    text
}

/// Makes `text` the text of `range` of `rope`.
fn read_into(rope: &Rope, range: Range<usize>, text: &mut String) {
    text.clear();
    for chunk in rope.byte_slice(range).chunks() {
        text.push_str(chunk);
    }
}

/// `folds` sorted, without empty ones, ones past the last line and ones
/// overlapping an earlier one.
fn valid_folds(mut folds: Vec<FoldRange>, line_count: usize) -> Vec<FoldRange> {
    crate::sort::sort_by_key(&mut folds, |fold| (fold.start, fold.end));
    let mut last_end = None;
    folds.retain(|fold| {
        let keep = fold.start < fold.end
            && fold.end < line_count
            && last_end.is_none_or(|end| fold.start > end);
        if keep {
            last_end = Some(fold.end);
        }
        keep
    });
    folds
}

fn shift(value: usize, delta: isize) -> usize {
    value.saturating_add_signed(delta)
}

#[cfg(test)]
mod tests {
    use nsh_core::geometry::px;

    use super::{
        super::{buffer::EditKind, types::Selections},
        *,
    };

    /// Every char 10 points, CJK 20.
    fn measure() -> Rc<dyn Fn(&str) -> Points> {
        Rc::new(|text: &str| {
            px(text
                .chars()
                .map(|c| {
                    if ('\u{4E00}'..='\u{9FFF}').contains(&c)
                        || ('\u{FF00}'..='\u{FFEF}').contains(&c)
                    {
                        20.0
                    } else {
                        10.0
                    }
                })
                .sum())
        })
    }

    fn map(buffer: &Buffer, wrap: Option<f32>, folds: Vec<FoldRange>) -> DisplayMap {
        let mut map = DisplayMap::new(measure(), 4);
        map.set_wrap_width(wrap.map(px));
        map.set_folds(folds);
        map.rebuild(buffer);
        map
    }

    fn ranges(map: &DisplayMap) -> Vec<Range<usize>> {
        map.rows.iter().map(|row| row.range.clone()).collect()
    }

    fn fold(start: usize, end: usize) -> FoldRange {
        FoldRange { start, end }
    }

    /// The map after an incremental edit equals one laid out from scratch.
    fn assert_same_as_rebuilt(map: &DisplayMap, buffer: &Buffer) {
        let fresh = self::map(buffer, map.wrap_width.map(|w| w.0), map.folds.clone());
        assert_eq!(map.rows, fresh.rows);
        assert_eq!(map.line_rows, fresh.line_rows);
        assert_eq!(map.folds, fresh.folds);
        assert_eq!(map.widest_row(), fresh.widest_row());
    }

    fn edit(buffer: &mut Buffer, map: &mut DisplayMap, range: Range<usize>, text: &str) {
        let selections = Selections::default();
        let changes = buffer.edit(
            vec![(range, text.to_string())],
            &selections,
            &selections,
            EditKind::Other,
        );
        let span = buffer.last_line_span().expect("a span");
        map.edited(buffer, span, &changes);
    }

    #[test]
    fn empty_text_is_one_empty_row() {
        let buffer = Buffer::new("");
        let map = map(&buffer, None, vec![]);
        assert_eq!(map.row_count(), 1);
        assert_eq!(map.row(0).range, 0..0);
        assert_eq!(map.row(5).range, 0..0);
        assert_eq!(map.widest_row(), Points::ZERO);
        assert_eq!(map.locate(&buffer, 0), (0, Points::ZERO));
        assert_eq!(map.offset_at(&buffer, 0, px(100.0)), 0);
    }

    #[test]
    fn rows_are_lines_without_wrap() {
        let buffer = Buffer::new("a\nbc\n");
        let map = map(&buffer, None, vec![]);
        assert_eq!(ranges(&map), vec![0..1, 2..4, 5..5]);
        assert!(map.rows.iter().all(|row| row.first));
        assert_eq!(map.line_row(1), 1);
        assert_eq!(map.line_row(9), 2);
        assert_eq!(map.widest_row(), px(20.0));
    }

    #[test]
    fn crlf_input_lays_out_as_lines() {
        let buffer = Buffer::new("ab\r\ncd\re");
        let map = map(&buffer, None, vec![]);
        assert_eq!(ranges(&map), vec![0..2, 3..5, 6..7]);
    }

    #[test]
    fn lines_end_at_line_feeds_only() {
        // Ropey counts U+2028 as a line break; the buffer does not.
        let mut buffer = Buffer::new("a\u{2028}b\nc");
        let mut map = map(&buffer, None, vec![]);
        assert_eq!(ranges(&map), vec![0..5, 6..7]);
        assert_eq!(map.locate(&buffer, 6), (1, Points::ZERO));
        edit(&mut buffer, &mut map, 6..6, "x\u{2029}\n");
        assert_same_as_rebuilt(&map, &buffer);
        assert_eq!(map.row_count(), 3);
    }

    #[test]
    fn wraps_after_whitespace() {
        let buffer = Buffer::new("hello world foo");
        let map = map(&buffer, Some(60.0), vec![]);
        assert_eq!(ranges(&map), vec![0..6, 6..12, 12..15]);
        assert_eq!(
            map.rows.iter().map(|row| row.first).collect::<Vec<_>>(),
            vec![true, false, false]
        );
        assert_eq!(map.line_row(0), 0);
        assert_eq!(map.widest_row(), px(60.0));
    }

    #[test]
    fn a_long_word_wraps_between_chars() {
        let buffer = Buffer::new("abcdefghij");
        let map = map(&buffer, Some(30.0), vec![]);
        assert_eq!(ranges(&map), vec![0..3, 3..6, 6..9, 9..10]);
    }

    #[test]
    fn continuation_rows_start_at_the_indentation() {
        let buffer = Buffer::new("    aaaa bbbb");
        let map = map(&buffer, Some(80.0), vec![]);
        assert_eq!(ranges(&map), vec![0..9, 9..13]);
        assert_eq!(map.row(0).indent, Points::ZERO);
        assert_eq!(map.row(1).indent, px(40.0));
        assert_eq!(map.x_of(&buffer, 9), px(40.0));
        assert_eq!(map.x_of(&buffer, 11), px(60.0));
        assert_eq!(map.offset_at(&buffer, 1, px(0.0)), 9);
        assert_eq!(map.offset_at(&buffer, 1, px(56.0)), 11);
    }

    #[test]
    fn an_indentation_over_half_the_width_is_not_kept() {
        let buffer = Buffer::new("      abcdefgh");
        let map = map(&buffer, Some(100.0), vec![]);
        assert_eq!(ranges(&map), vec![0..10, 10..14]);
        assert_eq!(map.row(1).indent, Points::ZERO);
    }

    #[test]
    fn cjk_is_measured_wide() {
        let buffer = Buffer::new("中文字");
        let map = map(&buffer, Some(50.0), vec![]);
        assert_eq!(ranges(&map), vec![0..6, 6..9]);
        assert_eq!(map.x_of(&buffer, 3), px(20.0));
        assert_eq!(map.offset_at(&buffer, 0, px(25.0)), 3);
    }

    /// Every row of `map` starts and ends between graphemes of `text`.
    fn assert_rows_between_graphemes(map: &DisplayMap, text: &str) {
        let bounds: Vec<usize> = text
            .grapheme_indices(true)
            .map(|(at, _)| at)
            .chain([text.len()])
            .collect();
        for range in ranges(map) {
            assert!(
                bounds.contains(&range.start) && bounds.contains(&range.end),
                "{range:?} splits a grapheme of {text:?}"
            );
        }
    }

    #[test]
    fn mixed_cjk_and_latin_wraps_between_cjk_chars() {
        // The CJK run fills the row instead of moving down whole after
        // the space.
        let buffer = Buffer::new("ab 中文字符");
        let map = map(&buffer, Some(70.0), vec![]);
        assert_eq!(ranges(&map), vec![0..9, 9..15]);
        // Latin text and CJK may break where they meet without a space.
        let buffer = Buffer::new("a Mac上没");
        let map = self::map(&buffer, Some(60.0), vec![]);
        assert_eq!(ranges(&map), vec![0..5, 5..11]);
    }

    #[test]
    fn closing_punctuation_never_starts_a_row() {
        // The comma would start the second row: the char before it goes
        // along.
        let buffer = Buffer::new("中文，字。");
        let map = map(&buffer, Some(50.0), vec![]);
        assert_eq!(ranges(&map), vec![0..3, 3..9, 9..15]);
    }

    #[test]
    fn opening_punctuation_never_ends_a_row() {
        let buffer = Buffer::new("说「你好」吧");
        let map = map(&buffer, Some(40.0), vec![]);
        assert_eq!(ranges(&map), vec![0..3, 3..9, 9..15, 15..18]);
    }

    #[test]
    fn small_kana_never_start_a_row() {
        // Small っ and ょ stay with the kana or kanji before them.
        let buffer = Buffer::new("ちょっと待って");
        let map = map(&buffer, Some(35.0), vec![]);
        assert_eq!(ranges(&map), vec![0..9, 9..12, 12..18, 18..21]);
    }

    #[test]
    fn code_wraps_only_after_whitespace() {
        // Where UAX #14 alone would split `->`, `!=`, `!done`, `|x|` and
        // `well-known`, rows break at the space before them (or, without
        // one, between graphemes), on ASCII lines and on lines with other
        // text alike.
        let cases: [(&str, f32, Vec<Range<usize>>); 10] = [
            ("fn f() -> T", 80.0, vec![0..7, 7..11]),
            ("a != b", 30.0, vec![0..2, 2..5, 5..6]),
            ("if !done", 50.0, vec![0..3, 3..8]),
            ("|x| x + 1", 20.0, vec![0..2, 2..4, 4..6, 6..8, 8..9]),
            ("well-known", 70.0, vec![0..7, 7..10]),
            ("注 fn f() -> T", 110.0, vec![0..11, 11..15]),
            ("注 a != b", 50.0, vec![0..6, 6..10]),
            ("注 if !done", 60.0, vec![0..7, 7..12]),
            ("注 |x| x + 1", 40.0, vec![0..4, 4..8, 8..12, 12..13]),
            ("注 well-known", 80.0, vec![0..4, 4..12, 12..14]),
        ];
        for (text, width, rows) in cases {
            let buffer = Buffer::new(text);
            let map = map(&buffer, Some(width), vec![]);
            assert_eq!(ranges(&map), rows, "{text:?} at {width}");
        }
    }

    /// Every row's width is its indent and its text's, measured from the
    /// row's start.
    fn assert_row_widths(map: &DisplayMap, text: &str) {
        let widths = map.widths.borrow();
        for (row, width) in map.rows.iter().zip(widths.iter()) {
            let measured = row.indent.0
                + map
                    .fonts
                    .run_width(row.range.start, &text[row.range.clone()]);
            assert!(
                (width - measured).abs() < 1e-3,
                "{:?} of {text:?}: {width} wide, measures {measured}",
                row.range
            );
        }
    }

    #[test]
    fn a_tab_moved_to_a_new_row_advances_from_its_start() {
        // The comma overflows after the tab (at 80) and never starts a row,
        // so the row breaks between the CJK chars and the tab moves down
        // with `文`: on the new row it reaches the first stop at 40, not 80,
        // and the comma (60) overflows there again.
        let text = "中文\t，";
        let buffer = Buffer::new(text);
        let map = map(&buffer, Some(50.0), vec![]);
        assert_eq!(ranges(&map), vec![0..3, 3..7, 7..10]);
        assert_row_widths(&map, text);
    }

    #[test]
    fn rows_of_random_lines_measure_what_they_hold() {
        let pool = [
            "a", "b", " ", " ", "\t", "-", "!", "(", ")", "/", "中", "文", "，", "。", "「", "」",
            "ち", "っ", "한", "😀", "🏻", "\u{301}", "\u{3000}",
        ];
        let mut seed = 0x2545_f491_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize
        };
        for _ in 0..4_000 {
            let len = next() % 40 + 1;
            let text: String = (0..len).map(|_| pool[next() % pool.len()]).collect();
            let width = [25.0, 40.0, 50.0, 70.0, 100.0][next() % 5];
            let buffer = Buffer::new(&text);
            let mut map = map(&buffer, Some(width), vec![]);
            // Half the lines with a stretch in a wider font.
            if next() % 2 == 0 {
                let bounds: Vec<usize> = text
                    .char_indices()
                    .map(|(at, _)| at)
                    .chain([text.len()])
                    .collect();
                let i = next() % (bounds.len() - 1);
                let j = i + 1 + next() % (bounds.len() - 1 - i);
                let (a, b) = (bounds[i], bounds[j]);
                map.set_fonts(&buffer, vec![font(20.0, 20.0)], vec![run(a..b, 0)], sized);
            }
            // A third of the lines with a label over some graphemes.
            let mut label = None;
            if next() % 3 == 0 {
                let bounds: Vec<usize> = text
                    .grapheme_indices(true)
                    .map(|(at, _)| at)
                    .chain([text.len()])
                    .collect();
                let i = next() % (bounds.len() - 1);
                let j = i + 1 + next() % (bounds.len() - 1 - i);
                let range = bounds[i]..bounds[j];
                map.set_replaced(&buffer, vec![labeled(range.clone(), (next() % 50) as f32)]);
                label = Some(range);
            }
            let rows = ranges(&map);
            if let Some(label) = &label {
                assert!(
                    rows.iter()
                        .all(|r| !(label.start < r.end && r.end < label.end)),
                    "{text:?} splits the label {label:?}: {rows:?}"
                );
            }
            assert_eq!(rows.first().map(|r| r.start), Some(0), "{text:?}");
            assert_eq!(rows.last().map(|r| r.end), Some(text.len()), "{text:?}");
            assert!(rows.windows(2).all(|w| w[0].end == w[1].start), "{text:?}");
            assert_rows_between_graphemes(&map, &text);
            assert_row_widths(&map, &text);
        }
    }

    #[test]
    fn opportunities_inside_a_grapheme_are_skipped() {
        // UAX #14 allows a break between 😀 and its skin tone modifier,
        // and between a space and a combining mark on it; each pair is one
        // grapheme. The opportunities after them still count.
        let text = "中😀🏻文";
        let buffer = Buffer::new(text);
        let map = map(&buffer, Some(50.0), vec![]);
        assert_eq!(ranges(&map), vec![0..11, 11..14]);
        assert_rows_between_graphemes(&map, text);
        let text = "中 \u{301}文，";
        let buffer = Buffer::new(text);
        let map = self::map(&buffer, Some(70.0), vec![]);
        assert_eq!(ranges(&map), vec![0..6, 6..12]);
        assert_rows_between_graphemes(&map, text);
        // The only opportunity is inside a grapheme: graphemes break.
        let text = "ab \u{301}cd";
        let buffer = Buffer::new(text);
        let map = self::map(&buffer, Some(40.0), vec![]);
        assert_eq!(ranges(&map), vec![0..5, 5..7]);
        assert_rows_between_graphemes(&map, text);
    }

    #[test]
    fn korean_wraps_between_syllables() {
        // As a browser's `word-break: normal`.
        let buffer = Buffer::new("한국어 문장입니다");
        let map = map(&buffer, Some(50.0), vec![]);
        assert_eq!(ranges(&map), vec![0..13, 13..25]);
    }

    #[test]
    fn ideographs_never_share_a_grapheme() {
        use unicode_linebreak::{BreakClass, break_property};
        use unicode_segmentation::UnicodeSegmentation;
        // `last_break` breaks between two ideographs without checking
        // graphemes: no ideographic char joins the one before or after it.
        let ideographs: Vec<char> = (0..=char::MAX as u32)
            .filter_map(char::from_u32)
            .filter(|&c| break_property(c as u32) == BreakClass::Ideographic)
            .collect();
        assert!(ideographs.contains(&'中') && ideographs.contains(&'か'));
        for &c in &ideographs {
            for pair in [format!("中{c}"), format!("{c}中"), format!("{c}{c}")] {
                assert_eq!(pair.graphemes(true).count(), 2, "{c:?} ({:04X})", c as u32);
            }
        }
    }

    #[test]
    fn a_run_without_opportunities_wraps_between_graphemes() {
        // Commas never start a row, but a row of only them must break
        // somewhere.
        let buffer = Buffer::new("，，，，");
        let map = map(&buffer, Some(50.0), vec![]);
        assert_eq!(ranges(&map), vec![0..6, 6..12]);
    }

    #[test]
    fn an_emoji_sequence_wraps_whole_among_cjk() {
        // A family emoji (three emoji joined by ZWJs) is one grapheme.
        let buffer = Buffer::new("中👨\u{200D}👩\u{200D}👧文");
        let map = map(&buffer, Some(40.0), vec![]);
        assert_eq!(ranges(&map), vec![0..3, 3..21, 21..24]);
    }

    #[test]
    fn wrapping_never_splits_a_grapheme() {
        // The thumbs up and its skin tone modifier are one grapheme.
        let buffer = Buffer::new("a👍🏽b");
        let map = map(&buffer, Some(20.0), vec![]);
        assert_eq!(ranges(&map), vec![0..1, 1..9, 9..10]);
        // A grapheme wider than the row still gets one.
        let map = self::map(&buffer, Some(5.0), vec![]);
        assert_eq!(ranges(&map), vec![0..1, 1..9, 9..10]);
        // No wrap: the caret steps over the grapheme as a whole.
        let map = self::map(&buffer, None, vec![]);
        assert_eq!(map.x_of(&buffer, 9), px(30.0));
        assert_eq!(map.offset_at(&buffer, 0, px(18.0)), 1);
        assert_eq!(map.offset_at(&buffer, 0, px(22.0)), 9);
    }

    #[test]
    fn a_press_on_a_cell_is_before_its_grapheme_on_whole_cells() {
        let buffer = Buffer::new("abc");
        let mut map = map(&buffer, None, vec![]);
        // A terminal presses at a Cell's center: `b`'s is 15 points.
        assert_eq!(map.offset_at(&buffer, 0, px(15.0)), 2, "nearer edge");
        map.set_cells(true);
        assert_eq!(map.offset_at(&buffer, 0, px(15.0)), 1);
        assert_eq!(map.offset_at(&buffer, 0, px(10.0)), 1);
        assert_eq!(map.offset_at(&buffer, 0, px(19.0)), 1);
        assert_eq!(map.offset_at(&buffer, 0, px(25.0)), 2);
        assert_eq!(map.offset_at(&buffer, 0, px(40.0)), 3, "past the end");
    }

    #[test]
    fn tabs_advance_to_the_next_stop() {
        let buffer = Buffer::new("a\tb\n\tc");
        let map = map(&buffer, None, vec![]);
        assert_eq!(map.x_of(&buffer, 1), px(10.0));
        assert_eq!(map.x_of(&buffer, 2), px(40.0));
        assert_eq!(map.x_of(&buffer, 3), px(50.0));
        assert_eq!(map.x_of(&buffer, 5), px(40.0));
        let text = map.row_text(&buffer, 0);
        assert_eq!(text.text, "a   b");
        assert_eq!(text.display_range(0..1), 0..1);
        assert_eq!(text.display_range(1..2), 1..4);
        assert_eq!(text.display_range(2..3), 4..5);
        assert_eq!(text.display_range(0..99), 0..5);
        assert_eq!(text.buffer_offset(2), 1);
        assert_eq!(text.buffer_offset(4), 2);
        assert_eq!(text.buffer_offset(5), 3);
        let text = map.row_text(&buffer, 1);
        assert_eq!(text.text, "    c");
        assert_eq!(text.display_range(5..6), 4..5);
        // Past the middle of the tab's advance is after it.
        assert_eq!(map.offset_at(&buffer, 0, px(24.0)), 1);
        assert_eq!(map.offset_at(&buffer, 0, px(26.0)), 2);
        assert_eq!(map.widest_row(), px(50.0));
    }

    #[test]
    fn a_replaced_range_is_one_unit() {
        let buffer = Buffer::new("a b\tcdef g\nxy");
        let label = |range: Range<usize>, width: f32| Replaced {
            range,
            item: Label { item: 0, width },
        };
        let mut map = map(&buffer, None, vec![]);
        // "cdef" (4..8) shown as a label 25 points wide, after the tab's
        // stop at 40.
        assert!(map.set_replaced(&buffer, vec![label(4..8, 25.0)]));
        assert!(!map.set_replaced(&buffer, vec![label(4..8, 25.0)]));
        assert_eq!(map.x_of(&buffer, 4), px(40.0));
        assert_eq!(map.x_of(&buffer, 6), px(40.0), "inside: at its start");
        assert_eq!(map.x_of(&buffer, 8), px(65.0));
        assert_eq!(map.x_of(&buffer, 10), px(85.0));
        assert_eq!(map.offset_at(&buffer, 0, px(50.0)), 4);
        assert_eq!(map.offset_at(&buffer, 0, px(55.0)), 8);
        let text = map.row_text(&buffer, 0);
        assert_eq!(text.text, "a b  g");
        assert_eq!(text.labels, vec![(4..8, 0)]);
        assert_eq!(text.display_range(8..10), 4..6);
        assert_eq!(text.display_range(5..7), 4..4);
        assert_eq!(text.buffer_offset(4), 4);
        assert_eq!(text.buffer_offset(5), 9);
        let spaces: Vec<(Points, bool)> = map
            .whitespace(&buffer, 0)
            .into_iter()
            .map(|w| (w.x, w.tab))
            .collect();
        assert_eq!(
            spaces,
            vec![(px(10.0), false), (px(30.0), true), (px(65.0), false)]
        );
        assert_eq!(map.widest_row(), px(85.0));
        // Shown as text again, the row is as before.
        assert!(map.set_replaced(&buffer, vec![]));
        assert_eq!(map.x_of(&buffer, 8), px(80.0));
        assert_eq!(map.widest_row(), px(100.0));
        // Wrapped, a label never splits, and laying out its line again
        // gives the rows a rebuild gives.
        let mut wrapped = self::map(&buffer, Some(60.0), vec![]);
        assert!(wrapped.set_replaced(&buffer, vec![label(4..8, 25.0)]));
        assert_eq!(ranges(&wrapped), vec![0..4, 4..10, 11..13]);
        let mut fresh = self::map(&buffer, Some(60.0), vec![]);
        fresh.fonts.replaced = vec![label(4..8, 25.0)];
        fresh.rebuild(&buffer);
        assert_eq!(wrapped.rows, fresh.rows);
        assert_eq!(wrapped.line_rows, fresh.line_rows);
    }

    #[test]
    fn an_empty_range_label_inserts_inline_width_without_hiding_text() {
        let buffer = Buffer::new("arc(0.0)");
        let label = |range: Range<usize>, item: usize, width: f32| Replaced {
            range,
            item: Label { item, width },
        };
        let mut map = map(&buffer, None, vec![]);
        // Inline label at 4..4 (before "0.0") and end-of-line label at 8..8.
        assert!(map.set_replaced(&buffer, vec![label(4..4, 0, 20.0), label(8..8, 1, 30.0)]));
        // Caret at 4 stands before the inline label; caret at 5 stands after it and '0'.
        assert_eq!(map.x_of(&buffer, 4), px(40.0));
        assert_eq!(map.x_of(&buffer, 5), px(70.0));
        // Caret at EOL stands before the end-of-line label.
        assert_eq!(map.x_of(&buffer, 8), px(100.0));
        // Row width includes both inline and end-of-line labels.
        assert_eq!(map.widest_row(), px(130.0));
        // Clicking anywhere on the inline label lands at offset 4.
        assert_eq!(map.offset_at(&buffer, 0, px(45.0)), 4);
        assert_eq!(map.offset_at(&buffer, 0, px(55.0)), 4);
        assert_eq!(map.offset_at(&buffer, 0, px(62.0)), 4);
        assert_eq!(map.offset_at(&buffer, 0, px(68.0)), 5);
        // Clicking on the end-of-line label lands at EOL.
        assert_eq!(map.offset_at(&buffer, 0, px(115.0)), 8);
        let text = map.row_text(&buffer, 0);
        assert_eq!(text.text, "arc(0.0)");
        assert_eq!(text.labels, vec![(4..4, 0), (8..8, 1)]);
        assert_eq!(text.display_range(4..7), 4..7);

        // Multiple empty-range labels at the same offset render in order.
        assert!(map.set_replaced(&buffer, vec![label(4..4, 0, 15.0), label(4..4, 1, 10.0)]));
        assert_eq!(map.x_of(&buffer, 4), px(40.0));
        assert_eq!(map.x_of(&buffer, 5), px(75.0));
        assert_eq!(map.row_text(&buffer, 0).labels, vec![(4..4, 0), (4..4, 1)]);

        // Empty line with an inline label.
        let empty = Buffer::new("");
        let mut empty_map = self::map(&empty, None, vec![]);
        assert!(empty_map.set_replaced(&empty, vec![label(0..0, 0, 25.0)]));
        assert_eq!(empty_map.x_of(&empty, 0), px(0.0));
        assert_eq!(empty_map.widest_row(), px(25.0));
        assert_eq!(empty_map.row_text(&empty, 0).labels, vec![(0..0, 0)]);

        // Soft wrap: an inline label moves with the text after it, and an EOL
        // label stays on the last row without creating an empty trailing row.
        let wrapped_buf = Buffer::new("ab cd");
        let mut wrapped = self::map(&wrapped_buf, Some(50.0), vec![]);
        assert!(wrapped.set_replaced(
            &wrapped_buf,
            vec![label(3..3, 0, 25.0), label(5..5, 1, 40.0)]
        ));
        assert_eq!(ranges(&wrapped), vec![0..3, 3..5]);
        assert!(wrapped.row_text(&wrapped_buf, 0).labels.is_empty());
        assert_eq!(
            wrapped.row_text(&wrapped_buf, 1).labels,
            vec![(3..3, 0), (5..5, 1)]
        );
    }

    #[test]
    fn spaces_before_closing_punctuation_hang_together() {
        // The row breaks between the CJK chars, not between the spaces:
        // no row starts with a space.
        let buffer = Buffer::new("中文中文  ，");
        let map = map(&buffer, Some(80.0), vec![]);
        assert_eq!(ranges(&map), vec![0..9, 9..17]);
        let buffer = Buffer::new("中  ，");
        let map = self::map(&buffer, Some(40.0), vec![]);
        assert_eq!(ranges(&map), vec![0..5, 5..8]);
    }

    #[test]
    fn row_text_maps_multibyte_text() {
        let buffer = Buffer::new("é\t中");
        let map = map(&buffer, None, vec![]);
        let text = map.row_text(&buffer, 0);
        assert_eq!(text.text, "é   中");
        assert_eq!(text.display_range(0..2), 0..2);
        assert_eq!(text.display_range(3..6), 5..8);
    }

    #[test]
    fn a_fold_shows_its_first_line() {
        let buffer = Buffer::new("a\nbb\nc\nd\ne");
        let map = map(&buffer, None, vec![fold(1, 3)]);
        assert_eq!(ranges(&map), vec![0..1, 2..4, 9..10]);
        assert_eq!(map.row_count(), 3);
        assert_eq!(map.line_row(2), 1);
        assert_eq!(map.line_row(3), 1);
        assert_eq!(map.line_row(4), 2);
        assert!(!map.is_hidden(1));
        assert!(map.is_hidden(2));
        assert!(map.is_hidden(3));
        assert!(!map.is_hidden(4));
        assert_eq!(map.fold_at(1), Some(fold(1, 3)));
        // An offset in a hidden line is at the end of the fold's first line.
        assert_eq!(map.locate(&buffer, 5), (1, px(20.0)));
        assert_eq!(map.locate(&buffer, 9), (2, Points::ZERO));
        let layout = map.layout(&buffer);
        assert_eq!(layout.row_count(), 3);
        assert_eq!(layout.row_range(2), 9..10);
    }

    #[test]
    fn invalid_folds_are_dropped() {
        let buffer = Buffer::new("a\nb\nc\nd");
        let map = map(
            &buffer,
            None,
            vec![fold(2, 9), fold(0, 1), fold(1, 2), fold(3, 3)],
        );
        assert_eq!(map.folds(), &[fold(0, 1)]);
    }

    #[test]
    fn locate_and_offset_at_soft_wrapped_rows() {
        let buffer = Buffer::new("hello world foo");
        let map = map(&buffer, Some(60.0), vec![]);
        // Where a line wraps is the start of the next row.
        assert_eq!(map.locate(&buffer, 6), (1, Points::ZERO));
        assert_eq!(map.locate(&buffer, 5), (0, px(50.0)));
        assert_eq!(map.locate(&buffer, 15), (2, px(30.0)));
        assert_eq!(map.offset_at(&buffer, 0, px(24.0)), 2);
        assert_eq!(map.offset_at(&buffer, 0, px(26.0)), 3);
        // Past a wrapped row's end: before its last grapheme.
        assert_eq!(map.offset_at(&buffer, 0, px(1000.0)), 5);
        assert_eq!(map.offset_at(&buffer, 2, px(1000.0)), 15);
        assert_eq!(map.offset_at(&buffer, 1, px(-5.0)), 6);
        let layout = map.layout(&buffer);
        assert_eq!(layout.locate(12), (2, Points::ZERO));
        assert_eq!(layout.offset_at(1, px(15.0)), 8);
    }

    #[test]
    fn edits_lay_out_only_their_lines() {
        let text = "fn main() {\n    let x = 1;\n}\n\nlast line here";
        for wrap in [None, Some(70.0)] {
            let mut buffer = Buffer::new(text);
            let mut map = map(&buffer, wrap, vec![]);
            // Typing in a line.
            edit(&mut buffer, &mut map, 20..20, "mut ");
            assert_same_as_rebuilt(&map, &buffer);
            // Breaking a line.
            edit(&mut buffer, &mut map, 5..5, "\n");
            assert_same_as_rebuilt(&map, &buffer);
            // Joining lines across several.
            let start = buffer.line_end(0);
            let end = buffer.line_start(3);
            edit(&mut buffer, &mut map, start..end, "");
            assert_same_as_rebuilt(&map, &buffer);
            // At the end, with multibyte text.
            let len = buffer.len();
            edit(&mut buffer, &mut map, len..len, "\n中文 👍🏽 é");
            assert_same_as_rebuilt(&map, &buffer);
            // Everything.
            let len = buffer.len();
            edit(&mut buffer, &mut map, 0..len, "");
            assert_same_as_rebuilt(&map, &buffer);
            assert_eq!(map.row_count(), 1);
        }
    }

    #[test]
    fn edits_shift_and_drop_folds() {
        let mut buffer = Buffer::new("l0\nl1\nl2\nl3\nl4\nl5\nl6");
        let mut map = map(&buffer, None, vec![fold(1, 2), fold(4, 5)]);
        // Lines inserted above shift both folds.
        edit(&mut buffer, &mut map, 0..0, "x\ny\n");
        assert_eq!(map.folds(), &[fold(3, 4), fold(6, 7)]);
        assert_same_as_rebuilt(&map, &buffer);
        // An edit in a hidden line drops its fold: its lines show again.
        let at = buffer.line_start(4);
        edit(&mut buffer, &mut map, at..at, "z");
        assert_eq!(map.folds(), &[fold(6, 7)]);
        assert_same_as_rebuilt(&map, &buffer);
        assert!(!map.is_hidden(4));
        // An edit after a fold keeps it.
        let at = buffer.len();
        edit(&mut buffer, &mut map, at..at, "\nmore");
        assert_eq!(map.folds(), &[fold(6, 7)]);
        assert_same_as_rebuilt(&map, &buffer);
        // Deleting a fold's first line drops it.
        let start = buffer.line_start(6);
        let end = buffer.line_start(7);
        edit(&mut buffer, &mut map, start..end, "");
        assert_eq!(map.folds(), &[]);
        assert_same_as_rebuilt(&map, &buffer);
    }

    #[test]
    fn a_stale_span_rebuilds() {
        let mut buffer = Buffer::new("a\nb");
        let mut map = map(&buffer, None, vec![]);
        buffer.reset("one\ntwo\nthree\nfour");
        map.edited(
            &buffer,
            LineSpan {
                first: 0,
                old_count: 1,
                new_count: 1,
            },
            &[],
        );
        assert_same_as_rebuilt(&map, &buffer);
        assert_eq!(map.row_count(), 4);
    }

    #[test]
    fn a_new_measure_clears_the_widths() {
        let buffer = Buffer::new("abc");
        let mut map = map(&buffer, None, vec![]);
        assert_eq!(map.widest_row(), px(30.0));
        map.set_measure(Rc::new(|text: &str| px(text.chars().count() as f32 * 7.0)));
        map.rebuild(&buffer);
        assert_eq!(map.widest_row(), px(21.0));
        assert_eq!(map.x_of(&buffer, 2), px(14.0));
    }

    #[test]
    fn widths_are_measured_once_per_char() {
        let calls = Rc::new(Cell::new(0));
        let counted = calls.clone();
        let mut map = DisplayMap::new(
            Rc::new(move |text: &str| {
                counted.set(counted.get() + 1);
                px(text.chars().count() as f32 * 10.0)
            }),
            4,
        );
        let buffer = Buffer::new("aaaa\nabab\nééé");
        map.set_wrap_width(Some(px(1000.0)));
        map.rebuild(&buffer);
        // a, b, é.
        assert_eq!(calls.get(), 3);
        map.widest_row();
        map.x_of(&buffer, 3);
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn a_big_file_lays_out_as_lines() {
        let text: Vec<String> = (0..100_000).map(|i| format!("line {i}\tvalue")).collect();
        let mut buffer = Buffer::new(&text.join("\n"));
        let mut map = map(&buffer, None, vec![]);
        assert_eq!(map.row_count(), 100_000);
        assert_eq!(map.line_row(99_999), 99_999);
        assert_eq!(map.row(50_000).line, 50_000);
        let at = buffer.line_start(99_999) + 4;
        assert_eq!(map.locate(&buffer, at), (99_999, px(40.0)));
        // An edit near the start shifts every row after it.
        edit(&mut buffer, &mut map, 0..0, "first\n");
        assert_eq!(map.row_count(), 100_001);
        assert_eq!(map.locate(&buffer, at + 6), (100_000, px(40.0)));
        assert_eq!(
            map.row(100_000).range,
            buffer.line_start(100_000)..buffer.len()
        );
    }

    #[test]
    fn whitespace_is_runs_of_spaces_and_tabs() {
        let buffer = Buffer::new("a  b\t c\n  x\nnone");
        let map = map(&buffer, None, vec![]);
        let ws = |start: usize, x: f32, width: f32, count: usize, tab: bool| Whitespace {
            start,
            x: px(x),
            width: px(width),
            count,
            tab,
        };
        // Two spaces in one run; the tab advances to its stop (40 → 80),
        // and the space after it starts a run of its own.
        assert_eq!(
            map.whitespace(&buffer, 0),
            vec![
                ws(1, 10.0, 20.0, 2, false),
                ws(4, 40.0, 40.0, 1, true),
                ws(5, 80.0, 10.0, 1, false),
            ]
        );
        assert_eq!(map.whitespace(&buffer, 1), vec![ws(8, 0.0, 20.0, 2, false)]);
        assert!(map.whitespace(&buffer, 2).is_empty());
    }

    /// A decoration's font: `size` points, rows `height` tall.
    fn font(size: f32, height: f32) -> Font {
        Font {
            family: "serif".into(),
            size: px(size),
            weight: nsh_core::element::FontWeight::NORMAL,
            line_height: px(height),
        }
    }

    /// Widths in a font of `size`: chars `size` points wide (the editor's
    /// are 10).
    fn sized(font: &Font) -> Rc<dyn Fn(&str) -> Points> {
        let size = font.size.0;
        Rc::new(move |text: &str| px(text.chars().count() as f32 * size))
    }

    fn run(range: Range<usize>, face: usize) -> FontRun {
        FontRun { range, face }
    }

    #[test]
    fn runs_are_measured_in_their_fonts() {
        let buffer = Buffer::new("ab cd\nef");
        let mut map = map(&buffer, None, vec![]);
        map.set_fonts(&buffer, vec![font(20.0, 20.0)], vec![run(3..5, 0)], sized);
        // `ab ` 10 points a char, `cd` 20.
        assert_eq!(map.x_of(&buffer, 4), px(50.0));
        assert_eq!(map.x_of(&buffer, 5), px(70.0));
        assert_eq!(map.widest_row(), px(70.0));
        assert_eq!(map.offset_at(&buffer, 0, px(45.0)), 4);
        assert_eq!(map.offset_at(&buffer, 0, px(35.0)), 3);
        assert_eq!(map.row_text(&buffer, 0).text, "ab cd");
        // A font no taller than the editor's keeps every row a line tall.
        assert!(map.tops.is_empty());
        assert_eq!(map.row_top(1), px(20.0));
    }

    #[test]
    fn rows_wrap_at_their_fonts_widths() {
        let buffer = Buffer::new("aa bb cc");
        let mut map = map(&buffer, Some(60.0), vec![]);
        assert_eq!(ranges(&map), vec![0..6, 6..8]);
        map.set_fonts(&buffer, vec![font(20.0, 20.0)], vec![run(3..5, 0)], sized);
        assert_eq!(ranges(&map), vec![0..3, 3..6, 6..8]);
        // As laid out from scratch with the fonts.
        let mut fresh = self::map(&buffer, Some(60.0), vec![]);
        fresh.carry_fonts(vec![font(20.0, 20.0)], vec![run(3..5, 0)], sized);
        fresh.rebuild(&buffer);
        assert_eq!(map.rows, fresh.rows);
    }

    #[test]
    fn a_break_before_a_stretch_in_a_font_measures_it_in_that_font() {
        // `abc` is 20 points a char: `c` overflows, the row breaks after
        // the space, and `ab` moves along at its own width.
        let text = "中 abc字";
        let buffer = Buffer::new(text);
        let mut map = map(&buffer, Some(80.0), vec![]);
        map.set_fonts(&buffer, vec![font(20.0, 20.0)], vec![run(4..7, 0)], sized);
        assert_eq!(ranges(&map), vec![0..4, 4..10]);
        assert_row_widths(&map, text);
    }

    /// `range` shown as a label `width` points wide.
    fn labeled(range: Range<usize>, width: f32) -> Replaced {
        Replaced {
            range,
            item: Label { item: 0, width },
        }
    }

    #[test]
    fn a_label_among_cjk_breaks_like_a_character_there() {
        // "中文" (2..8) as a label 50 wide: the row breaks before it (after
        // the space) and after it (before 字), never inside it.
        let text = "x 中文字";
        let buffer = Buffer::new(text);
        let mut map = map(&buffer, Some(60.0), vec![]);
        assert!(map.set_replaced(&buffer, vec![labeled(2..8, 50.0)]));
        assert_eq!(ranges(&map), vec![0..2, 2..8, 8..11]);
        assert_row_widths(&map, text);
        // "ab" (6..8) as a label after 中文: a break before it.
        let text = "中文ab字";
        let buffer = Buffer::new(text);
        let mut map = self::map(&buffer, Some(60.0), vec![]);
        assert!(map.set_replaced(&buffer, vec![labeled(6..8, 30.0)]));
        assert_eq!(ranges(&map), vec![0..6, 6..11]);
        assert_row_widths(&map, text);
    }

    #[test]
    fn closing_punctuation_never_starts_a_row_after_a_label() {
        // No break between the label and the comma: the row breaks before
        // the label.
        let text = "中ab，";
        let buffer = Buffer::new(text);
        let mut map = map(&buffer, Some(50.0), vec![]);
        assert!(map.set_replaced(&buffer, vec![labeled(3..5, 20.0)]));
        assert_eq!(ranges(&map), vec![0..3, 3..8]);
        assert_row_widths(&map, text);
    }

    #[test]
    fn a_label_between_ascii_chars_breaks_only_after_whitespace() {
        // `#fff` (8..12) as a label after `obj.`: as the text it replaces,
        // it stays with `obj.`, and the row breaks at the space.
        let text = "注 obj.#fff";
        let buffer = Buffer::new(text);
        let mut map = map(&buffer, Some(85.0), vec![]);
        assert!(map.set_replaced(&buffer, vec![labeled(8..12, 20.0)]));
        assert_eq!(ranges(&map), vec![0..4, 4..12]);
        assert_row_widths(&map, text);
    }

    #[test]
    fn a_tab_in_a_font_advances_to_its_stops() {
        // Tab stops every 4 spaces of the tab's font: 80 points at 20.
        let buffer = Buffer::new("a\tb");
        let mut map = map(&buffer, None, vec![]);
        map.set_fonts(&buffer, vec![font(20.0, 20.0)], vec![run(0..3, 0)], sized);
        assert_eq!(map.x_of(&buffer, 2), px(80.0));
        // Spaces of its font up to the stop: three.
        assert_eq!(map.row_text(&buffer, 0).text, "a   b");
    }

    #[test]
    fn rows_are_as_tall_as_their_tallest_font() {
        let mut buffer = Buffer::new("# Title\nbody\n## Sub\nend");
        let mut map = map(&buffer, None, vec![]);
        let fonts = || vec![font(15.0, 30.0), font(12.5, 25.0)];
        map.set_fonts(&buffer, fonts(), vec![run(0..7, 0), run(13..19, 1)], sized);
        let tops: Vec<Points> = (0..=5).map(|row| map.row_top(row)).collect();
        assert_eq!(tops, [0.0, 30.0, 50.0, 75.0, 95.0, 115.0].map(px).to_vec());
        assert_eq!(map.row_height(0), px(30.0));
        assert_eq!(map.row_height(2), px(25.0));
        assert_eq!(map.row_height(3), px(20.0));
        assert_eq!(map.rows_height(), px(95.0));
        assert_eq!(map.row_at_y(px(29.9)), 0);
        assert_eq!(map.row_at_y(px(30.0)), 1);
        assert_eq!(map.row_at_y(px(60.0)), 2);
        assert_eq!(map.row_at_y(px(-5.0)), 0);
        assert_eq!(map.row_at_y(px(1000.0)), 3);

        // Typing at the title's end: its run grows with it (carried
        // through the edit), its row stays tall.
        map.carry_fonts(fonts(), vec![run(0..8, 0), run(14..20, 1)], sized);
        edit(&mut buffer, &mut map, 7..7, "!");
        assert_eq!(map.row_top(3), px(75.0));
        // A new line after `body`: the rows below move down a line.
        map.carry_fonts(fonts(), vec![run(0..8, 0), run(18..24, 1)], sized);
        edit(&mut buffer, &mut map, 13..13, "\nnew");
        assert_eq!(map.row_top(3), px(70.0));
        assert_eq!(map.row_height(3), px(25.0));
        assert_eq!(map.rows_height(), px(115.0));
        assert_eq!(map.rows, self::map(&buffer, None, vec![]).rows);

        // Without the fonts every row is a line tall again.
        map.set_fonts(&buffer, vec![], vec![], sized);
        assert!(map.tops.is_empty());
        assert_eq!(map.row_top(3), px(60.0));
        assert_eq!(map.row_at_y(px(60.0)), 3);
    }

    #[test]
    fn new_fonts_lay_out_only_their_lines_and_keep_the_folds() {
        let buffer = Buffer::new("aa bb cc\nfn f() {\n  x\n}\naa bb cc\nlast");
        let mut map = map(&buffer, Some(60.0), vec![fold(1, 3)]);
        let before = map.rows.clone();
        // A run on the last `bb`.
        map.set_fonts(&buffer, vec![font(20.0, 30.0)], vec![run(27..29, 0)], sized);
        assert_eq!(map.folds(), &[fold(1, 3)]);
        assert_eq!(map.rows[..3], before[..3]);
        assert_eq!(map.row_count(), before.len() + 1);
        let mut fresh = self::map(&buffer, Some(60.0), vec![fold(1, 3)]);
        fresh.carry_fonts(vec![font(20.0, 30.0)], vec![run(27..29, 0)], sized);
        fresh.rebuild(&buffer);
        assert_eq!(map.rows, fresh.rows);
        assert_eq!(map.line_rows, fresh.line_rows);
        assert_eq!(map.tops, fresh.tops);
        // A run over a folded line: the fold's row is as tall.
        map.set_fonts(&buffer, vec![font(20.0, 30.0)], vec![run(9..11, 0)], sized);
        assert_eq!(map.folds(), &[fold(1, 3)]);
        assert_eq!(map.row_height(map.line_row(1)), px(30.0));
        assert_eq!(map.row_height(map.row_count() - 2), px(20.0));
        // The same fonts again change nothing.
        let rows = map.rows.clone();
        map.set_fonts(&buffer, vec![font(20.0, 30.0)], vec![run(9..11, 0)], sized);
        assert_eq!(map.rows, rows);
    }

    /// `map` laid out from scratch with its fonts and runs: the same rows
    /// and tops.
    fn assert_same_with_fonts(map: &DisplayMap, buffer: &Buffer) {
        let mut fresh = self::map(buffer, map.wrap_width.map(|w| w.0), map.folds.clone());
        let fonts = map.fonts.faces.iter().map(|f| f.font.clone()).collect();
        fresh.carry_fonts(fonts, map.fonts.runs.clone(), sized);
        fresh.rebuild(buffer);
        assert_eq!(map.rows, fresh.rows);
        assert_eq!(map.line_rows, fresh.line_rows);
        assert_eq!(map.tops, fresh.tops);
    }

    /// Replaces `range` with `text`, the runs carried through the edit.
    fn edit_carrying(buffer: &mut Buffer, map: &mut DisplayMap, range: Range<usize>, text: &str) {
        let selections = Selections::default();
        let changes = buffer.edit(
            vec![(range, text.to_string())],
            &selections,
            &selections,
            EditKind::Other,
        );
        map.carry_runs(&changes);
        let span = buffer.last_line_span().expect("a span");
        map.edited(buffer, span, &changes);
    }

    /// Every other line of 300 a heading in a font 30 points tall.
    fn headings() -> (Buffer, DisplayMap) {
        let text: Vec<String> = (0..300)
            .map(|i| match i % 2 {
                0 => format!("# head {i}"),
                _ => format!("body {i}"),
            })
            .collect();
        let buffer = Buffer::new(&text.join("\n"));
        let mut map = map(&buffer, None, vec![]);
        let runs = (0..300)
            .step_by(2)
            .map(|line| run(buffer.line_start(line)..buffer.line_end(line), 0))
            .collect();
        map.set_fonts(&buffer, vec![font(15.0, 30.0)], runs, sized);
        (buffer, map)
    }

    #[test]
    fn an_edit_far_above_tall_rows_keeps_their_tops() {
        let (mut buffer, mut map) = headings();
        assert_eq!(map.rows_height(), px(150.0 * 30.0 + 150.0 * 20.0));
        // Typing in a body line and in a heading: no row's height changes.
        let at = buffer.line_start(1) + 2;
        edit_carrying(&mut buffer, &mut map, at..at, "x");
        assert_same_with_fonts(&map, &buffer);
        let at = buffer.line_start(0) + 3;
        edit_carrying(&mut buffer, &mut map, at..at, "yy");
        assert_eq!(map.fonts.runs[0].range, 0..buffer.line_end(0));
        assert_same_with_fonts(&map, &buffer);
        assert_eq!(map.row_top(299), px(150.0 * 30.0 + 149.0 * 20.0));
    }

    #[test]
    fn an_edit_that_changes_a_rows_height_moves_the_rows_below() {
        let (mut buffer, mut map) = headings();
        // The first heading's text deleted: its run goes, its row is a
        // line tall, the same rows below it 10 points higher.
        let end = buffer.line_end(0);
        edit_carrying(&mut buffer, &mut map, 0..end, "");
        assert_eq!(map.row_height(0), px(20.0));
        assert_eq!(map.row_top(2), px(40.0));
        assert_same_with_fonts(&map, &buffer);
        // A line break inside a heading: both its lines are in its run.
        let at = buffer.line_start(2) + 4;
        edit_carrying(&mut buffer, &mut map, at..at, "\n");
        assert_eq!(map.row_height(2), px(30.0));
        assert_eq!(map.row_height(3), px(30.0));
        assert_same_with_fonts(&map, &buffer);
        // A heading and the body line after it deleted.
        let (start, end) = (buffer.line_start(5), buffer.line_start(7));
        edit_carrying(&mut buffer, &mut map, start..end, "");
        assert_same_with_fonts(&map, &buffer);
        // Wrapped: a line growing a row above tall ones.
        map.set_wrap_width(Some(px(200.0)));
        map.rebuild(&buffer);
        let at = buffer.line_end(10);
        let rows = map.row_count();
        edit_carrying(&mut buffer, &mut map, at..at, "wwwwwwwwwwwwwww ");
        assert_eq!(map.row_count(), rows + 1);
        assert_same_with_fonts(&map, &buffer);
    }

    // Blocks.

    /// Blocks as `(line, above, height)`, by their index.
    fn with_blocks(map: &mut DisplayMap, buffer: &Buffer, blocks: &[(usize, bool, f32)]) {
        let items = blocks
            .iter()
            .enumerate()
            .map(|(item, &(line, above, height))| (line, above, height, item));
        map.set_blocks(buffer, items);
    }

    /// The blocks' lines and sides, by index.
    fn block_lines(map: &DisplayMap) -> Vec<(usize, usize, bool)> {
        let mut out: Vec<_> = map
            .blocks
            .iter()
            .map(|b| (b.item, b.line, b.above))
            .collect();
        out.sort_unstable();
        out
    }

    /// The blocks in view of every row: index, top, height.
    fn placed(map: &DisplayMap) -> Vec<(usize, f32, f32)> {
        map.blocks_in(0..map.row_count())
            .into_iter()
            .map(|b| (b.item, b.top.0, b.height.0))
            .collect()
    }

    /// An edit carrying the blocks first, as the state does.
    fn edit_with_blocks(
        buffer: &mut Buffer,
        map: &mut DisplayMap,
        range: Range<usize>,
        text: &str,
    ) {
        let selections = Selections::default();
        let changes = buffer.edit(
            vec![(range, text.to_string())],
            &selections,
            &selections,
            EditKind::Other,
        );
        map.carry_blocks(buffer, &changes);
        let span = buffer.last_line_span().expect("a span");
        map.edited(buffer, span, &changes);
    }

    /// The rows' slots after an edit equal those laid out from scratch
    /// with the blocks where the edit left them.
    fn assert_slots_same_as_rebuilt(map: &DisplayMap, buffer: &Buffer) {
        assert_same_as_rebuilt(map, buffer);
        let mut fresh = self::map(buffer, map.wrap_width.map(|w| w.0), map.folds.clone());
        let items = map
            .blocks
            .iter()
            .map(|b| (b.line, b.above, b.height, b.item));
        fresh.set_blocks(buffer, items);
        assert_eq!(map.tops, fresh.tops);
        assert_eq!(map.inner, fresh.inner);
        assert_eq!(placed(map), placed(&fresh));
    }

    #[test]
    fn blocks_take_room_between_rows() {
        let buffer = Buffer::new("a\nb\nc");
        let mut map = map(&buffer, None, vec![]);
        with_blocks(&mut map, &buffer, &[(0, false, 50.0), (2, true, 30.0)]);
        // Rows keep their text's top and height; the room is between them.
        assert_eq!(map.row_top(0), px(0.0));
        assert_eq!(map.row_height(0), px(20.0));
        assert_eq!(map.row_top(1), px(70.0));
        assert_eq!(map.row_top(2), px(120.0));
        assert_eq!(map.slot_top(2), px(90.0));
        assert_eq!(map.row_height(2), px(20.0));
        assert_eq!(map.rows_height(), px(140.0));
        // A block's room is its row's slot, and no row's text.
        assert_eq!(map.row_at_y(px(30.0)), 0);
        assert_eq!(map.row_at_y(px(100.0)), 2);
        assert!(map.in_block_room(px(30.0)));
        assert!(map.in_block_room(px(100.0)));
        assert!(!map.in_block_room(px(10.0)));
        assert!(!map.in_block_room(px(75.0)));
        assert!(!map.in_block_room(px(150.0)));
        assert!(map.room_before(1));
        assert!(map.room_before(2));
        assert_eq!(placed(&map), vec![(0, 20.0, 50.0), (1, 90.0, 30.0)]);
        // Only the blocks of the rows asked for.
        assert_eq!(map.blocks_in(1..3).len(), 1);
        // Without blocks, rows are a line tall again.
        with_blocks(&mut map, &buffer, &[]);
        assert_eq!(map.row_top(2), px(40.0));
        assert!(!map.in_block_room(px(30.0)));
    }

    #[test]
    fn a_page_counts_the_blocks_room() {
        let buffer = Buffer::new("0\n1\n2\n3\n4\n5\n6\n7");
        let mut map = map(&buffer, None, vec![]);
        // Without blocks, a page of 3 rows is 3 rows.
        assert_eq!(map.paged(0, 3), 3);
        // 100 below line 1: rows 0 and 1 at 0 and 20, the block from 40,
        // row 2 at 140.
        with_blocks(&mut map, &buffer, &[(1, false, 100.0)]);
        // 60 down from row 0 is in row 1's slot; from row 1, still: a row
        // on at least.
        assert_eq!(map.paged(0, 3), 1);
        assert_eq!(map.paged(1, 3), 2);
        // Past the block the rows are a line tall again.
        assert_eq!(map.paged(2, 3), 5);
        assert_eq!(map.paged(5, -3), 2);
        assert_eq!(map.paged(2, -3), 1);
        // Beyond the first and the last row.
        assert_eq!(map.paged(1, -3), -1);
        assert_eq!(map.paged(6, 3), 8);
    }

    #[test]
    fn blocks_of_one_line_stack_in_order() {
        let buffer = Buffer::new("a\n\nc");
        let mut map = map(&buffer, None, vec![]);
        // Two below line 0, one below and one above the empty line 1 (its
        // start is its end): above first, each side in the app's order.
        with_blocks(
            &mut map,
            &buffer,
            &[
                (0, false, 10.0),
                (1, false, 7.0),
                (0, false, 20.0),
                (1, true, 5.0),
            ],
        );
        assert_eq!(map.row_top(1), px(55.0));
        assert_eq!(
            placed(&map),
            vec![
                (0, 20.0, 10.0),
                (2, 30.0, 20.0),
                (3, 50.0, 5.0),
                (1, 75.0, 7.0)
            ]
        );
        assert_eq!(map.row_top(2), px(82.0));
    }

    #[test]
    fn a_wrapped_lines_blocks_stand_above_its_first_row_and_below_its_last() {
        let buffer = Buffer::new("aaaa aaaa aaaa\nb");
        let mut map = map(&buffer, Some(60.0), vec![]);
        assert_eq!(map.row_count(), 4);
        with_blocks(&mut map, &buffer, &[(0, true, 10.0), (0, false, 30.0)]);
        assert_eq!(map.row_top(0), px(10.0));
        assert_eq!(map.row_top(1), px(30.0));
        assert_eq!(map.row_top(2), px(50.0));
        assert_eq!(map.row_top(3), px(100.0));
        assert!(!map.room_before(1));
        assert!(map.room_before(3));
        assert_eq!(placed(&map), vec![(0, 0.0, 10.0), (1, 70.0, 30.0)]);
    }

    #[test]
    fn a_fold_hides_the_blocks_inside_it() {
        let buffer = Buffer::new("a\nb\nc\nd");
        // Folded: lines 1 and 2 hide under line 0.
        let mut map = map(&buffer, None, vec![fold(0, 2)]);
        with_blocks(
            &mut map,
            &buffer,
            &[
                (0, true, 10.0),
                (0, false, 20.0),
                (1, true, 30.0),
                (2, false, 40.0),
                (3, true, 50.0),
            ],
        );
        // Above the fold's line, and above the line after it.
        assert_eq!(placed(&map), vec![(0, 0.0, 10.0), (4, 30.0, 50.0)]);
        assert_eq!(map.row_top(1), px(80.0));
        assert_eq!(map.rows_height(), px(100.0));
        // Unfolded, all show.
        map.set_folds(vec![]);
        map.rebuild(&buffer);
        assert_eq!(placed(&map).len(), 5);
        assert_eq!(map.rows_height(), px(230.0));
    }

    #[test]
    fn a_block_past_the_last_line_stands_by_the_last() {
        let buffer = Buffer::new("a\nb");
        let mut map = map(&buffer, None, vec![]);
        // No room for a block of no height, or one not a number.
        with_blocks(
            &mut map,
            &buffer,
            &[(9, false, 10.0), (0, false, 0.0), (0, true, f32::NAN)],
        );
        // Index, line, above: line 9 is the last line, 1.
        assert_eq!(
            block_lines(&map),
            vec![(0, 1, false), (1, 0, false), (2, 0, true)]
        );
        assert_eq!(placed(&map), vec![(0, 40.0, 10.0)]);
        assert_eq!(map.rows_height(), px(50.0));
    }

    #[test]
    fn a_terminals_blocks_take_whole_rows() {
        let buffer = Buffer::new("a\nb");
        let mut map = map(&buffer, None, vec![]);
        map.set_cells(true);
        with_blocks(&mut map, &buffer, &[(0, false, 25.0)]);
        assert_eq!(map.row_top(1), px(60.0));
        assert_eq!(placed(&map), vec![(0, 20.0, 40.0)]);
    }

    #[test]
    fn blocks_keep_to_their_lines_through_edits() {
        let mut buffer = Buffer::new("one\ntwo\nthree");
        let mut map = map(&buffer, None, vec![]);
        // 0: below "one", 1: above "two", 2: below "three".
        with_blocks(
            &mut map,
            &buffer,
            &[(0, false, 10.0), (1, true, 20.0), (2, false, 30.0)],
        );
        // Typing at either end of a line keeps its blocks there.
        edit_with_blocks(&mut buffer, &mut map, 3..3, "!");
        edit_with_blocks(&mut buffer, &mut map, 5..5, "~");
        assert_eq!(buffer.text(), "one!\n~two\nthree");
        assert_eq!(
            block_lines(&map),
            vec![(0, 0, false), (1, 1, true), (2, 2, false)]
        );
        assert_slots_same_as_rebuilt(&map, &buffer);
        // A line break at the end of "one!": the block below stays below it.
        edit_with_blocks(&mut buffer, &mut map, 4..4, "\n");
        assert_eq!(
            block_lines(&map),
            vec![(0, 0, false), (1, 2, true), (2, 3, false)]
        );
        assert_slots_same_as_rebuilt(&map, &buffer);
        // A line break at the start of "~two": the block above goes with it.
        let at = buffer.line_start(2);
        edit_with_blocks(&mut buffer, &mut map, at..at, "\n");
        assert_eq!(buffer.text(), "one!\n\n\n~two\nthree");
        assert_eq!(
            block_lines(&map),
            vec![(0, 0, false), (1, 3, true), (2, 4, false)]
        );
        assert_slots_same_as_rebuilt(&map, &buffer);
        // Lines inserted above move every block down.
        edit_with_blocks(&mut buffer, &mut map, 0..0, "zero\n");
        assert_eq!(
            block_lines(&map),
            vec![(0, 1, false), (1, 4, true), (2, 5, false)]
        );
        assert_slots_same_as_rebuilt(&map, &buffer);
    }

    #[test]
    fn a_deleted_lines_blocks_stay_where_it_was() {
        let mut buffer = Buffer::new("a\nb\nc\nd");
        let mut map = map(&buffer, None, vec![]);
        // Above and below "b".
        with_blocks(&mut map, &buffer, &[(1, true, 10.0), (1, false, 20.0)]);
        // "b" deleted with its line break: both stand by "c", which took its
        // place.
        let (start, end) = (buffer.line_start(1), buffer.line_start(2));
        edit_with_blocks(&mut buffer, &mut map, start..end, "");
        assert_eq!(buffer.text(), "a\nc\nd");
        assert_eq!(block_lines(&map), vec![(0, 1, true), (1, 1, false)]);
        assert_slots_same_as_rebuilt(&map, &buffer);
        // "c" joined to "a" (its line break deleted): the block above it goes
        // above the joined line, before the one below.
        edit_with_blocks(&mut buffer, &mut map, 1..2, "");
        assert_eq!(buffer.text(), "ac\nd");
        assert_eq!(block_lines(&map), vec![(0, 0, true), (1, 0, false)]);
        assert_eq!(placed(&map), vec![(0, 0.0, 10.0), (1, 30.0, 20.0)]);
        assert_slots_same_as_rebuilt(&map, &buffer);
        // Everything deleted: they stand by the one empty line.
        let len = buffer.len();
        edit_with_blocks(&mut buffer, &mut map, 0..len, "");
        assert_eq!(block_lines(&map), vec![(0, 0, true), (1, 0, false)]);
        assert_eq!(map.rows_height(), px(50.0));
        assert_slots_same_as_rebuilt(&map, &buffer);
    }

    #[test]
    fn blocks_and_tall_rows_together() {
        // The slots equal those of a map laid out from scratch with the
        // same runs and blocks.
        fn assert_same(map: &DisplayMap, buffer: &Buffer) {
            let mut fresh = self::map(buffer, None, vec![]);
            let fonts = map.fonts.faces.iter().map(|f| f.font.clone()).collect();
            fresh.carry_fonts(fonts, map.fonts.runs.clone(), sized);
            fresh.rebuild(buffer);
            let items = map
                .blocks
                .iter()
                .map(|b| (b.line, b.above, b.height, b.item));
            fresh.set_blocks(buffer, items);
            assert_eq!(map.rows, fresh.rows);
            assert_eq!(map.tops, fresh.tops);
            assert_eq!(map.inner, fresh.inner);
        }
        fn edit(buffer: &mut Buffer, map: &mut DisplayMap, range: Range<usize>, text: &str) {
            let selections = Selections::default();
            let changes = buffer.edit(
                vec![(range, text.to_string())],
                &selections,
                &selections,
                EditKind::Other,
            );
            map.carry_runs(&changes);
            map.carry_blocks(buffer, &changes);
            let span = buffer.last_line_span().expect("a span");
            map.edited(buffer, span, &changes);
        }
        let (mut buffer, mut map) = headings();
        with_blocks(&mut map, &buffer, &[(0, false, 15.0), (4, true, 25.0)]);
        // The first heading's row is 30 tall, the block below it next.
        assert_eq!(map.row_height(0), px(30.0));
        assert_eq!(map.row_top(1), px(45.0));
        assert_eq!(map.row_top(4), px(15.0 + 2.0 * 30.0 + 2.0 * 20.0 + 25.0));
        assert_same(&map, &buffer);
        // A body line between the blocks.
        let at = buffer.line_start(2);
        edit(&mut buffer, &mut map, at..at, "x\n");
        assert_same(&map, &buffer);
        // The first heading's text deleted: its row is a line tall, its
        // block still below it.
        let end = buffer.line_end(0);
        edit(&mut buffer, &mut map, 0..end, "");
        assert_eq!(map.row_height(0), px(20.0));
        assert_eq!(map.row_top(1), px(35.0));
        assert_same(&map, &buffer);
    }

    #[test]
    fn edited_keeps_widest_cached_unless_widest_row_shrinks_or_turns_eager() {
        // 1. Eager mode (<= EAGER_ROWS): editing a non-widest line or growing
        //    the widest line keeps `widest` cached; shrinking it invalidates
        //    and recomputes the exact new maximum.
        let mut buffer = Buffer::new("short\nvery_long_line\nmid_line\n");
        let mut map = map(&buffer, None, vec![]);
        assert_eq!(map.widest_row(), px(140.0));
        assert_eq!(map.widest.get(), Some(140.0));

        // Grow a non-widest line without exceeding widest: stays cached.
        edit(&mut buffer, &mut map, 5..5, "12");
        assert_eq!(map.widest.get(), Some(140.0));
        assert_same_as_rebuilt(&map, &buffer);

        // Grow a non-widest line past widest: updates cached widest in place.
        edit(&mut buffer, &mut map, 0..0, "0123456789_extra_");
        assert_eq!(map.widest.get(), Some(240.0));
        assert_same_as_rebuilt(&map, &buffer);

        // Grow the widest line itself: stays cached and grows.
        edit(&mut buffer, &mut map, 0..0, "++");
        assert_eq!(map.widest.get(), Some(260.0));
        assert_same_as_rebuilt(&map, &buffer);

        // Shrink the unique widest line: invalidates and recomputes to 140.
        let line0_end = buffer.line_end(0);
        edit(&mut buffer, &mut map, 0..line0_end, "hi");
        assert_eq!(map.widest.get(), None);
        assert_eq!(map.widest_row(), px(140.0));
        assert_same_as_rebuilt(&map, &buffer);

        // 2. Lazy mode (> EAGER_ROWS) and crossing EAGER_ROWS -> eager.
        let mut text = String::new();
        for i in 0..=EAGER_ROWS {
            if i == 5 {
                text.push_str("wwwwwwwwwwwwwwwwwwww");
            } else if i == EAGER_ROWS {
                text.push_str("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzz");
            } else {
                text.push_str("aa");
            }
            if i < EAGER_ROWS {
                text.push('\n');
            }
        }
        let mut big = Buffer::new(&text);
        let mut big_map = map_for_text(&big);
        assert!(big_map.row_count() > EAGER_ROWS);
        big_map.measure_rows(0..20);
        assert_eq!(big_map.widest_row(), px(200.0));

        // Non-widest edit in lazy mode keeps `widest` cached without rescanning.
        let at = big.line_end(1);
        edit(&mut big, &mut big_map, at..at, "b");
        assert_eq!(big_map.widest.get(), Some(200.0));
        assert_eq!(big_map.widest_row(), px(200.0));

        // Growing the widest row in lazy mode keeps `widest` cached.
        let w_end = big.line_end(5);
        edit(&mut big, &mut big_map, w_end..w_end, "ww");
        assert_eq!(big_map.widest.get(), Some(220.0));
        assert_eq!(big_map.widest_row(), px(220.0));

        // Shrinking the widest row in lazy mode invalidates and rescans to 30 ("aab").
        let w_start = big.line_start(5);
        let w_end = big.line_end(5);
        edit(&mut big, &mut big_map, w_start..w_end, "x");
        assert_eq!(big_map.widest.get(), None);
        big_map.measure_rows(0..20);
        assert_eq!(big_map.widest_row(), px(30.0));

        // Deleting a line so row count drops from > EAGER_ROWS to <= EAGER_ROWS
        // must clear `widest` so the previously unmeasured last line (300 px)
        // is eagerly measured on the next `widest_row()` call.
        let del = big.line_start(2)..big.line_start(3);
        edit(&mut big, &mut big_map, del, "");
        assert_eq!(big_map.row_count(), EAGER_ROWS);
        assert_eq!(big_map.widest.get(), None);
        assert_eq!(big_map.widest_row(), px(300.0));
        assert_same_as_rebuilt(&big_map, &big);
    }

    fn map_for_text(buffer: &Buffer) -> DisplayMap {
        map(buffer, None, vec![])
    }

    /// The byte offsets that start a `Units` unit of `text` (at byte 0), plus
    /// its end: the boundaries a row may break at.
    fn unit_boundaries(text: &str, replaced: &[Replaced]) -> Vec<usize> {
        let mut bounds: Vec<usize> = units(text, 0, replaced, true)
            .map(|(at, _, _)| at)
            .chain([text.len()])
            .collect();
        bounds.sort_unstable();
        bounds.dedup();
        bounds
    }

    /// Every row boundary of `map` is a `Units` boundary of `text` (at byte
    /// 0): a row never breaks inside a grapheme, even one split by a label.
    fn assert_rows_between_units(map: &DisplayMap, text: &str) {
        let bounds = unit_boundaries(text, &map.fonts.replaced);
        for range in ranges(map) {
            assert!(
                bounds.contains(&range.start) && bounds.contains(&range.end),
                "{range:?} splits a unit of {text:?}"
            );
        }
    }

    #[test]
    fn an_inline_label_inside_a_grapheme_breaks_at_unit_boundaries() {
        // The inline label at byte 4 splits the 🇺🇸 pair: the visible runs are
        // 🇺, [label], 🇸🇯, 🇵, x. A row must break at 12 (after 🇸🇯), never at 8
        // (inside it), and its cached width must equal the measured one.
        for size in [56.0, 120.0] {
            let text = "🇺🇸🇯🇵x";
            let buffer = Buffer::new(text);
            let mut map = map(&buffer, Some(60.0), vec![]);
            map.set_replaced(&buffer, vec![labeled(4..4, 30.0)]);
            map.set_fonts(&buffer, vec![font(size, size)], vec![run(8..12, 0)], sized);
            assert_eq!(ranges(&map), vec![0..12, 12..17], "font size {size}");
            assert_rows_between_units(&map, text);
            assert_row_widths(&map, text);
            assert_eq!(map.widest_row(), px(60.0), "font size {size}");
        }
    }

    #[test]
    fn a_replacing_label_splitting_a_flag_keeps_the_break_after_the_next_grapheme() {
        // "🇺" (0..4) replaced: the runs are [label], 🇸🇯, 🇵, x. The break at 12
        // (after 🇸🇯) is valid and must not be rejected.
        let text = "🇺🇸🇯🇵x";
        let buffer = Buffer::new(text);
        let mut map = map(&buffer, Some(60.0), vec![]);
        map.set_replaced(&buffer, vec![labeled(0..4, 40.0)]);
        assert_eq!(ranges(&map), vec![0..12, 12..17]);
        assert_rows_between_units(&map, text);
        assert_row_widths(&map, text);
        assert_eq!(map.widest_row(), px(60.0));
        assert_eq!(
            crate::editor::line_break::text_break(text, 0, 4, 0, 12, true),
            Some(12)
        );
    }

    #[test]
    fn inline_labels_keep_normal_breaks_at_their_boundaries() {
        // An inline label at the space's boundary ("ab[hint] cd") or after it
        // ("ab [hint]cd") must not stop the break after the space.
        let text = "ab cd";
        {
            let buffer = Buffer::new(text);
            let mut map = map(&buffer, Some(30.0), vec![]);
            map.set_replaced(&buffer, vec![labeled(2..2, 10.0)]);
            assert_eq!(ranges(&map), vec![0..3, 3..5]);
            assert_rows_between_units(&map, text);
            assert_row_widths(&map, text);
            assert_eq!(map.widest_row(), px(40.0));
        }
        // The second label sits after the space.
        {
            let buffer = Buffer::new(text);
            let mut map = map(&buffer, Some(30.0), vec![]);
            map.set_replaced(&buffer, vec![labeled(3..3, 10.0)]);
            assert_eq!(ranges(&map), vec![0..3, 3..5]);
            assert_rows_between_units(&map, text);
            assert_row_widths(&map, text);
            assert_eq!(map.widest_row(), px(30.0));
        }
    }

    #[test]
    fn non_ascii_inline_labels_keep_normal_breaks_in_last_break() {
        // Non-ASCII lines go through `last_break`; empty-range inline labels
        // must bound grapheme runs without suppressing normal breaks at their
        // byte offset (including stacked inline labels and replacing+inline).
        let cases = [
            ("é cd", 45.0, vec![labeled(3..3, 10.0)], vec![0..3, 3..5]),
            ("中 xy", 55.0, vec![labeled(4..4, 10.0)], vec![0..4, 4..6]),
            (
                "中 xy",
                55.0,
                vec![labeled(4..4, 5.0), labeled(4..4, 5.0)],
                vec![0..4, 4..6],
            ),
            ("a中文", 45.0, vec![labeled(4..4, 15.0)], vec![0..4, 4..7]),
            ("中文xy", 65.0, vec![labeled(6..6, 15.0)], vec![0..6, 6..8]),
            (
                "a中文x",
                45.0,
                vec![labeled(1..4, 20.0), labeled(4..4, 15.0)],
                vec![0..4, 4..8],
            ),
        ];
        for (text, width, labels, expected) in cases {
            let buffer = Buffer::new(text);
            let mut map = map(&buffer, Some(width), vec![]);
            map.set_replaced(&buffer, labels.clone());
            assert_eq!(
                ranges(&map),
                expected,
                "text={text:?} width={width} labels={labels:?}"
            );
            assert_rows_between_units(&map, text);
            assert_row_widths(&map, text);
        }
    }

    #[test]
    fn weight_runs_measure_without_growing_rows() {
        let buffer = Buffer::new("ab cd\nef");
        let mut map = map(&buffer, None, vec![]);
        let bold = Font {
            weight: nsh_core::element::FontWeight::SEMIBOLD,
            ..font(10.0, 20.0)
        };
        let measure = |f: &Font| -> Rc<dyn Fn(&str) -> Points> {
            let w = if f.weight.0 >= 600 { 15.0 } else { 10.0 };
            Rc::new(move |text: &str| px(text.chars().count() as f32 * w))
        };
        map.set_fonts(&buffer, vec![bold], vec![run(3..5, 0)], measure);
        // `ab ` 10 points a char, bold `cd` 15 points a char -> 60 points total.
        assert_eq!(map.x_of(&buffer, 4), px(45.0));
        assert_eq!(map.x_of(&buffer, 5), px(60.0));
        assert_eq!(map.widest_row(), px(60.0));
        assert_eq!(map.offset_at(&buffer, 0, px(40.0)), 4);
        // Weight alone keeps every row at the base line height with no row tops.
        assert!(map.tops.is_empty());
        assert_eq!(map.row_top(1), px(20.0));
    }

    /// 30 000 characters on one line, of code or of code and CJK text.
    fn long_line(cjk: bool) -> String {
        match cjk {
            false => "let value = compute(1, 2);\t".repeat(1_200),
            true => "let 值 = compute(一, 二)；\t注释 ".repeat(1_200),
        }
    }

    #[test]
    fn a_very_long_row_draws_its_start_only() {
        for text in [
            long_line(false),
            long_line(true),
            format!("{}{}", "a".repeat(DRAWN_CHARS - 1), "👩‍👩‍👧".repeat(9)),
        ] {
            let buffer = Buffer::new(&text);
            let map = map(&buffer, None, vec![]);
            assert_eq!(map.row(0).range, 0..text.len());
            let drawn = map.drawn(&buffer, 0);
            let chars = text[drawn.clone()].chars().count();
            assert!((DRAWN_CHARS - 64..=DRAWN_CHARS).contains(&chars), "{chars}");
            assert!(
                text.grapheme_indices(true).any(|(at, _)| at == drawn.end),
                "between graphemes"
            );
            assert_eq!(map.row_text(&buffer, 0).range, drawn);
            // Everything past the cut is at it, and a press there before it.
            let cut = map.x_of(&buffer, drawn.end);
            assert_eq!(map.x_of(&buffer, text.len()), cut);
            assert_eq!(map.x_of(&buffer, drawn.end + 200), cut);
            assert_eq!(map.offset_at(&buffer, 0, px(1e9)), drawn.end);
            assert_eq!(map.widest_row(), cut + measure()(CUT_MARK));
            map.assert_widths_measured(&buffer);
        }
    }

    #[test]
    fn places_on_a_long_row_are_where_measuring_to_them_puts_them() {
        for text in [long_line(false), long_line(true), "👩‍👩‍👧 ".repeat(200)] {
            let mut buffer = Buffer::new(&text);
            let mut map = map(&buffer, None, vec![]);
            map.set_fonts(
                &buffer,
                vec![font(20.0, 20.0)],
                vec![run(1_500..1_518, 0)],
                sized,
            );
            let label = buffer.clip(2_000)..buffer.clip(2_030);
            let inline = buffer.clip(2_500);
            let labels = vec![labeled(label, 35.0), labeled(inline..inline, 15.0)];
            map.set_replaced(&buffer, labels);
            let check = |map: &DisplayMap, buffer: &Buffer| {
                let drawn = map.drawn(buffer, 0);
                for offset in (0..drawn.end).step_by(37).chain([inline, drawn.end]) {
                    let offset = buffer.clip(offset);
                    let inside = map
                        .fonts
                        .replaced
                        .iter()
                        .find(|m| m.range.start < offset && offset < m.range.end);
                    let to = inside.map_or(offset, |m| m.range.start);
                    let text = buffer.slice(0..to);
                    assert_eq!(map.x_of(buffer, offset).0, map.fonts.run_width(0, &text));
                }
            };
            check(&map, &buffer);
            // An edit before them moves them all.
            let selections = Selections::default();
            let edits = vec![(0..0, "abc".to_string())];
            let changes = buffer.edit(edits, &selections, &selections, EditKind::Other);
            map.carry_runs(&changes);
            map.adjust_replaced(&changes);
            map.edited(&buffer, buffer.last_line_span().expect("a span"), &changes);
            check(&map, &buffer);
        }
    }

    #[test]
    fn a_row_of_as_many_characters_as_are_drawn_is_whole() {
        let text = "注".repeat(DRAWN_CHARS);
        let buffer = Buffer::new(&text);
        let map = map(&buffer, None, vec![]);
        assert_eq!(map.drawn(&buffer, 0), 0..text.len());
        assert_eq!(map.offset_at(&buffer, 0, px(1e9)), text.len());
    }

    #[test]
    fn a_label_counts_as_one_character_drawn() {
        let text = "a".repeat(DRAWN_CHARS * 3);
        let buffer = Buffer::new(&text);
        let mut map = map(&buffer, None, vec![]);
        // Over the cut: the label shows, and what is left after it.
        let label = DRAWN_CHARS - 5..DRAWN_CHARS + 5;
        map.set_replaced(&buffer, vec![labeled(label, 30.0)]);
        assert_eq!(map.drawn(&buffer, 0), 0..DRAWN_CHARS + 9);
        // One that is the last character drawn, and one just past them.
        map.set_replaced(
            &buffer,
            vec![labeled(DRAWN_CHARS - 1..DRAWN_CHARS + 5, 30.0)],
        );
        assert_eq!(map.drawn(&buffer, 0), 0..DRAWN_CHARS + 5);
        map.set_replaced(&buffer, vec![labeled(DRAWN_CHARS..DRAWN_CHARS + 5, 30.0)]);
        assert_eq!(map.drawn(&buffer, 0), 0..DRAWN_CHARS);
        // A long text shown as a short label leaves the row whole.
        map.set_replaced(&buffer, vec![labeled(5..text.len() - 5, 30.0)]);
        assert_eq!(map.drawn(&buffer, 0), 0..text.len());
        assert_eq!(map.row_text(&buffer, 0).text, "a".repeat(10));
        assert_eq!(map.x_of(&buffer, text.len()), px(130.0));
    }

    #[test]
    fn an_edit_wraps_a_long_line_again_around_it_only() {
        for cjk in [false, true] {
            let mut buffer = Buffer::new(&format!("before\n{}\nafter", long_line(cjk)));
            let mut map = map(&buffer, Some(300.0), vec![]);
            let (rows, len) = (map.row_count(), buffer.line_len(1));
            let at = buffer.clip(buffer.line_start(1) + len / 2);
            let selections = Selections::default();
            let changes = buffer.edit(
                vec![(at..at, "x y".to_string())],
                &selections,
                &selections,
                EditKind::Other,
            );
            let (again, moved, laid) = map
                .rewrap(&buffer, 1..2, 2, 1..rows - 1, &changes)
                .expect("wrapped around the edit");
            assert_eq!(moved, 3);
            assert!(again.len() < 40 && laid.rows.len() < 40, "{again:?}");
            map.edited(&buffer, buffer.last_line_span().expect("a span"), &changes);
            assert_same_as_rebuilt(&map, &buffer);
        }
    }

    #[test]
    fn random_edits_of_a_long_line_lay_out_what_a_rebuild_does() {
        let pool = [
            "a",
            " ",
            "\t",
            "words of code ",
            "中",
            "，",
            "「文」",
            "👩‍👩‍👧",
            "\u{301}",
            "\n",
            "",
        ];
        let mut seed = 0x9e37_79b9_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize
        };
        for cjk in [false, true] {
            for width in [70.0, 300.0, 1_000.0] {
                let line = long_line(cjk);
                let line = &line[..line.floor_char_boundary(2 * LONG_LINE)];
                let text = format!("one\n    {line}\nlast");
                let mut buffer = Buffer::new(&text);
                let mut map = map(&buffer, Some(width), vec![]);
                for _ in 0..40 {
                    // One to three edits, near each other, the line's ends
                    // and its indentation among the places.
                    let len = buffer.len();
                    let mut at = match next() % 6 {
                        0 => next() % 12,
                        1 => len - next() % 12,
                        _ => next() % len,
                    };
                    let mut edits = Vec::new();
                    for _ in 0..next() % 3 + 1 {
                        let from = buffer.clip(at.min(len));
                        let to = buffer
                            .clip((from + next() % 80 * (next() % 2)).min(len))
                            .max(from);
                        edits.push((from..to, pool[next() % pool.len()].to_string()));
                        at = to + next() % 400;
                    }
                    let selections = Selections::default();
                    let changes = buffer.edit(edits, &selections, &selections, EditKind::Other);
                    if changes.is_empty() {
                        continue;
                    }
                    let span = buffer.last_line_span().expect("a span");
                    map.edited(&buffer, span, &changes);
                    assert_same_as_rebuilt(&map, &buffer);
                    if next() % 4 == 0
                        && let Some((changes, _)) = buffer.undo()
                    {
                        let span = buffer.last_line_span().expect("a span");
                        map.edited(&buffer, span, &changes);
                        assert_same_as_rebuilt(&map, &buffer);
                    }
                }
            }
        }
    }
}
