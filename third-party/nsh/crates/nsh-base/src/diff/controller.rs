//! The diff view's controller: the two texts, their model and rows, the
//! revisions bindings subscribe to, and what props and the ref do to them.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ops::Range,
    rc::Rc,
};

use nsh_core::prelude::*;
use ropey::Rope;
use rustc_hash::FxHashMap;

use super::{
    DiffAnnotation, DiffChange, DiffExpand, DiffFile, DiffHunk, DiffInline, DiffLayout,
    DiffLineRange, DiffSide, DiffStats, DiffViewEvent, DiffViewProps,
    files::{self, Files, Joined, Segment},
    geometry::{self, Geometry},
    layout::{self, Expansions, Layout, Options, Row},
    model::{self, DiffModel, InlineMode},
};
use crate::{
    editor::{
        controller::font_family,
        highlight::{
            GUESS_CONTEXT, GUESS_DISTANCE, Highlighter, LOOKAHEAD, SLICE, Syntax, off_thread,
        },
        languages,
        state::Font,
    },
    syntax::Token,
};

/// Columns a tab takes.
const TAB: usize = 4;

/// One side's text: its lines, their highlighting, and how they are
/// numbered.
pub(crate) struct Side {
    pub(crate) text: String,
    rope: Rope,
    /// The start of every line.
    starts: Vec<usize>,
    pub(crate) highlighter: Option<Highlighter>,
    /// The widest line, in columns (tabs expanded).
    pub(crate) columns: usize,
    /// A patch's numbering: `(first line in the text, its number in the
    /// file)` of each hunk, in order. Empty: line `i` is number `i + 1`.
    numbers: Vec<(usize, usize)>,
    /// A patch's files' lines, each highlighted on its own (`files.rs`);
    /// empty: `highlighter` highlights the whole text.
    pub(crate) segments: Vec<Segment>,
}

impl Side {
    fn new(text: String, numbers: Vec<(usize, usize)>) -> Side {
        let mut side = Side {
            rope: Rope::new(),
            text: String::new(),
            starts: Vec::new(),
            highlighter: None,
            columns: 0,
            numbers,
            segments: Vec::new(),
        };
        side.replace_text(&text);
        side
    }

    fn replace_text(&mut self, text: &str) {
        if self.text == text {
            return;
        }
        if let Some(highlighter) = &mut self.highlighter {
            super::highlight::edit(highlighter, &mut self.rope, &self.text, text);
        } else {
            self.rope = Rope::from_str(text);
        }
        self.text.clear();
        self.text.push_str(text);
        self.starts = starts(text);
        self.columns = (0..self.starts.len())
            .map(|line| display_columns(self.line(line)))
            .max()
            .unwrap_or(0);
    }

    /// How many lines it has (a final line break makes none).
    pub(crate) fn lines(&self) -> usize {
        self.starts.len()
    }

    /// Line `line`, without its line break.
    pub(crate) fn line(&self, line: usize) -> &str {
        line_of(&self.text, &self.starts, line)
    }

    /// The number line `line` shows (from 1, as in the file).
    pub(crate) fn number(&self, line: usize) -> usize {
        let at = self.numbers.partition_point(|(first, _)| *first <= line);
        match at.checked_sub(1).map(|i| self.numbers[i]) {
            Some((first, number)) => number + (line - first),
            None => line + 1,
        }
    }

    /// The largest number a line shows (numbers restart with each file of
    /// a patch).
    fn last_number(&self) -> usize {
        let mut last = self.number(self.lines());
        for pair in self.numbers.windows(2) {
            last = last.max(pair[0].1 + (pair[1].0 - pair[0].0));
        }
        last
    }

    /// The tokens of `line` (ranges within it), empty while it is not
    /// highlighted.
    fn tokens(&self, line: usize) -> Vec<(Range<usize>, Token)> {
        if !self.segments.is_empty() {
            return files::tokens(&self.segments, line);
        }
        self.highlighter
            .as_ref()
            .and_then(|h| h.tokens(line))
            .map(<[_]>::to_vec)
            .unwrap_or_default()
    }
}

/// Adds joined line `line` to its segment's visible lines. The entries stay
/// ordered by segment index, with at most one range for each.
fn touch_segment_line(lines: &mut Vec<(usize, Range<usize>)>, segments: &[Segment], line: usize) {
    let Some(index) = files::segment_at(segments, line) else {
        return;
    };
    match lines.binary_search_by_key(&index, |(segment, _)| *segment) {
        Ok(at) => {
            let lines = &mut lines[at].1;
            lines.start = lines.start.min(line);
            lines.end = lines.end.max(line + 1);
        }
        Err(at) => lines.insert(at, (index, line..line + 1)),
    }
}

/// What a side of a row shows.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RowCell {
    /// The row's kind on this side.
    pub(crate) kind: Tint,
    /// Its text in spans.
    pub(crate) spans: Vec<Span>,
}

/// How a cell is tinted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tint {
    Context,
    Added,
    Deleted,
    Filler,
}

fn tints(kind: layout::Kind) -> (Tint, Tint) {
    use layout::Kind;
    match kind {
        Kind::Context => (Tint::Context, Tint::Context),
        Kind::Added => (Tint::Filler, Tint::Added),
        Kind::Deleted => (Tint::Deleted, Tint::Filler),
        Kind::Modified => (Tint::Deleted, Tint::Added),
    }
}

/// A run of a line's text with one token and whether it changed within
/// the line.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Span {
    pub(crate) text: String,
    pub(crate) token: Option<Token>,
    pub(crate) changed: bool,
}

/// The changed ranges within a paired old line and new line.
type Changed = (Vec<Range<usize>>, Vec<Range<usize>>);
/// A patch's numbering of each side (`Side::numbers`).
pub(crate) type Numbers = (Vec<(usize, usize)>, Vec<(usize, usize)>);

/// Indexed line pairs for one hunk (unified rows' inline word diffs).
struct HunkPairs {
    old_to_new: FxHashMap<usize, usize>,
    new_to_old: FxHashMap<usize, usize>,
}

impl HunkPairs {
    fn from_pairs(pairs: Vec<model::Pair>) -> Self {
        let mut old_to_new = FxHashMap::default();
        let mut new_to_old = FxHashMap::default();
        for pair in pairs {
            if let (Some(o), Some(n)) = (pair.old, pair.new) {
                old_to_new.insert(o, n);
                new_to_old.insert(n, o);
            }
        }
        Self {
            old_to_new,
            new_to_old,
        }
    }

    fn partner(&self, old: Option<usize>, new: Option<usize>) -> Option<usize> {
        match (old, new) {
            (Some(o), _) => self.old_to_new.get(&o).copied(),
            (_, Some(n)) => self.new_to_old.get(&n).copied(),
            _ => None,
        }
    }
}

/// The view's state.
pub(crate) struct State {
    pub(crate) old: Side,
    pub(crate) new: Side,
    pub(crate) model: DiffModel,
    pub(crate) rows: Vec<Row>,
    pub(crate) expansions: Expansions,
    /// Whether the texts are a patch's (only its hunks' lines).
    pub(crate) patch: bool,
    pub(crate) font: Font,
    /// The width of a column.
    pub(crate) column: Points,
    /// What highlights the texts' language (a patch's files: each
    /// segment's own).
    syntax: Syntax,
    /// The changed ranges of paired lines, by `(old, new)` line.
    inline: HashMap<(usize, usize), Changed>,
    /// The inline mode the cached ranges in `inline` were computed for.
    inline_mode: DiffInline,
    /// The pairs of hunks' lines, by hunk (unified rows' words).
    pairs: FxHashMap<usize, HunkPairs>,
    /// Where the rows are (their wrapped lines, the annotations under
    /// them).
    pub(crate) geometry: Geometry,
    /// The rows are side by side.
    pub(crate) split: bool,
    /// The width of a side's text box (`softWrap` wraps in it).
    pub(crate) text_box: Points,
    /// Columns a line wraps at, `None` while lines do not wrap.
    pub(crate) wrap_columns: Option<usize>,
    /// Each row's wrapped lines.
    row_lines: Vec<u32>,
    /// The app's annotations.
    pub(crate) annotations: Vec<DiffAnnotation>,
    /// Where each annotation shows: its row and its offset below that row's
    /// text; `None` while its line is collapsed (or not in the texts).
    pub(crate) placed: Vec<Option<(usize, Points)>>,
    /// First index in `annotations` for each annotation id, for O(1) lookups.
    annotation_index: FxHashMap<SharedString, usize>,
    /// Indices of placed annotations grouped by row, in `annotations` order.
    row_annotations: FxHashMap<usize, Vec<usize>>,
    /// The annotations' heights as they laid out, by id.
    pub(crate) annotation_heights: HashMap<SharedString, Points>,
    /// A patch's files (none for two texts).
    pub(crate) files: Files,
    /// Lines that differ only in whitespace are unchanged (`ignoreWhitespace`).
    pub(crate) ignore_whitespace: bool,
    /// Each change's last row takes a row below it for the app's hunk
    /// actions (a terminal's: placed over the rows, they would cover code).
    pub(crate) action_rows: bool,
}

impl State {
    fn new(font: Font, column: Points) -> State {
        State {
            old: Side::new(String::new(), Vec::new()),
            new: Side::new(String::new(), Vec::new()),
            model: DiffModel::compute("", ""),
            rows: Vec::new(),
            expansions: Expansions::default(),
            patch: false,
            font,
            column,
            syntax: Syntax::Plain,
            inline: HashMap::new(),
            inline_mode: DiffInline::default(),
            pairs: FxHashMap::default(),
            geometry: Geometry::default(),
            split: true,
            text_box: Points::ZERO,
            wrap_columns: None,
            row_lines: Vec::new(),
            annotations: Vec::new(),
            placed: Vec::new(),
            annotation_index: FxHashMap::default(),
            row_annotations: FxHashMap::default(),
            annotation_heights: HashMap::new(),
            files: Files::default(),
            ignore_whitespace: false,
            action_rows: false,
        }
    }

    /// Updates the texts and model when either text or the comparison changes.
    fn set_texts(&mut self, old: &str, new: &str, ignore_whitespace: bool) -> bool {
        if !self.patch
            && self.ignore_whitespace == ignore_whitespace
            && self.old.text == old
            && self.new.text == new
        {
            return false;
        }
        if self.patch {
            for side in [&mut self.old, &mut self.new] {
                side.highlighter = None;
                side.numbers.clear();
                side.segments.clear();
            }
        }
        self.old.replace_text(old);
        self.new.replace_text(new);
        self.model = DiffModel::compute_with(old, new, ignore_whitespace);
        self.ignore_whitespace = ignore_whitespace;
        self.patch = false;
        self.expansions.clear();
        self.inline.clear();
        self.pairs.clear();
        self.files.set(Vec::new());
        true
    }

    /// Shows a patch's files, joined.
    fn set_patch(&mut self, joined: Joined, ignore_whitespace: bool) {
        let Joined {
            old,
            new,
            numbers,
            model,
            segments,
            sections,
            ..
        } = joined;
        self.model = model;
        for (side, text, numbers, mut segments) in [
            (&mut self.old, old, numbers.0, segments.0),
            (&mut self.new, new, numbers.1, segments.1),
        ] {
            side.highlighter = None;
            files::retain_highlighters(&mut side.segments, &mut segments);
            side.replace_text(&text);
            side.numbers = numbers;
            side.segments = segments;
        }
        self.ignore_whitespace = ignore_whitespace;
        self.patch = true;
        self.expansions.clear();
        self.inline.clear();
        self.pairs.clear();
        self.files.set(sections);
    }

    fn set_syntax(&mut self, syntax: Syntax) -> bool {
        if self.syntax.same(&syntax) {
            return false;
        }
        self.syntax = syntax;
        self.old.highlighter = None;
        self.new.highlighter = None;
        true
    }

    /// Whether a side has a language to highlight.
    fn highlighted(&self) -> bool {
        !self.syntax.is_plain()
            || files::hinted(&self.old.segments)
            || files::hinted(&self.new.segments)
    }

    /// Whether the highlighters can be made (the built-in syntaxes are
    /// loaded, where a side needs them).
    fn ready(&self) -> bool {
        self.syntax.ready() && files::ready(&self.old.segments) && files::ready(&self.new.segments)
    }

    fn make_highlighters(&mut self) {
        let ready = self.syntax.ready();
        for side in [&mut self.old, &mut self.new] {
            if side.segments.is_empty() {
                if ready && side.highlighter.is_none() {
                    side.highlighter = Highlighter::with(&self.syntax);
                }
            } else {
                side.highlighter = None;
                files::make_highlighters(&mut side.segments);
            }
        }
    }

    /// Lays the rows out again.
    fn relayout(&mut self, props: &DiffViewProps) {
        let options = Options {
            layout: match props.layout.get_untracked() {
                DiffLayout::Split => Layout::Split,
                DiffLayout::Unified => Layout::Unified,
            },
            context: props.context_lines.get_untracked() as usize,
            expand_all: props.expand_all.get_untracked(),
            headers: Vec::new(),
        };
        self.split = options.layout == Layout::Split;
        self.rows = if self.files.any() {
            let headers =
                self.files.count() > 1 || props.render_file_header.get_untracked().is_some();
            self.files.rows(options.layout, headers)
        } else {
            layout::rows(
                &self.model,
                &self.old.text,
                &self.new.text,
                &options,
                &self.expansions,
            )
        };
        self.wrap_columns =
            wrap_columns(props.soft_wrap.get_untracked(), self.text_box, self.column);
        self.measure_rows();
    }

    /// Counts each row's wrapped lines again, and places the rows.
    pub(crate) fn measure_rows(&mut self) {
        let columns = self.wrap_columns;
        // Without wrapping, or when every line fits, a row is a line.
        let fits = columns.is_none_or(|c| self.old.columns <= c && self.new.columns <= c);
        self.row_lines = if fits {
            vec![1; self.rows.len()]
        } else {
            let columns = columns.unwrap_or(usize::MAX);
            let count = |side: &Side, line: Option<usize>| {
                line.map_or(1, |l| {
                    geometry::wrapped_lines(&expand_tabs(side.line(l)), columns)
                })
            };
            self.rows
                .iter()
                .map(|row| match row {
                    Row::Line { old, new, .. } if self.split => {
                        count(&self.old, *old).max(count(&self.new, *new)) as u32
                    }
                    Row::Line { old, new, .. } => match new {
                        Some(_) => count(&self.new, *new) as u32,
                        None => count(&self.old, *old) as u32,
                    },
                    Row::Separator { .. } | Row::File { .. } => 1,
                })
                .collect()
        };
        self.place();
    }

    /// Places the rows and the annotations under them: a split row's
    /// annotations stack on their side and the row takes the taller
    /// stack; unified, they stack in order.
    pub(crate) fn place(&mut self) {
        let mut extra = vec![Points::ZERO; self.rows.len()];
        self.placed = vec![None; self.annotations.len()];
        self.annotation_index.clear();
        self.row_annotations.clear();
        if !self.annotations.is_empty() {
            self.annotation_index.reserve(self.annotations.len());
            // The row of every annotated line.
            let mut at: FxHashMap<(DiffSide, usize), usize> = FxHashMap::default();
            at.reserve(self.annotations.len());
            for (index, a) in self.annotations.iter().enumerate() {
                self.annotation_index.entry(a.id.clone()).or_insert(index);
                at.insert((a.side, a.line as usize), usize::MAX);
            }
            for (index, row) in self.rows.iter().enumerate() {
                if let Row::Line { old, new, .. } = row {
                    for key in [
                        old.map(|l| (DiffSide::Old, l)),
                        new.map(|l| (DiffSide::New, l)),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        if let Some(slot) = at.get_mut(&key) {
                            *slot = index;
                        }
                    }
                }
            }
            let mut stacks: FxHashMap<(usize, DiffSide), Points> = FxHashMap::default();
            for (index, annotation) in self.annotations.iter().enumerate() {
                let row = at[&(annotation.side, annotation.line as usize)];
                if row == usize::MAX {
                    continue;
                }
                let stack = if self.split {
                    annotation.side
                } else {
                    DiffSide::New
                };
                let below = stacks.entry((row, stack)).or_default();
                self.placed[index] = Some((row, *below));
                self.row_annotations.entry(row).or_default().push(index);
                *below += self
                    .annotation_heights
                    .get(&annotation.id)
                    .copied()
                    .unwrap_or_default();
                extra[row] = extra[row].max(*below);
            }
        }
        if self.action_rows {
            for (row, height) in extra.iter_mut().enumerate().take(self.rows.len()) {
                *height += self.action_row_extra(row);
            }
        }
        self.geometry = Geometry::new(&self.row_lines, &extra, self.font.line_height);
    }

    fn action_row_extra(&self, row: usize) -> Points {
        if !self.action_rows {
            return Points::ZERO;
        }
        if let Some(Row::Line { hunk: Some(h), .. }) = self.rows.get(row) {
            let ends =
                !matches!(self.rows.get(row + 1), Some(Row::Line { hunk: Some(n), .. }) if n == h);
            if ends {
                return self.font.line_height;
            }
        }
        Points::ZERO
    }

    /// Updates one annotation's measured height and adjusts only its row in
    /// `geometry` (O(log N) instead of a full O(N + A) `place()`). Returns
    /// whether the height changed.
    pub(crate) fn update_annotation_height(&mut self, id: &SharedString, height: Points) -> bool {
        let known = self.annotation_heights.get(id).copied();
        if known.is_some_and(|h| (h - height).abs() < px(0.5)) {
            return false;
        }
        self.annotation_heights.insert(id.clone(), height);
        // Duplicate ids across rows fall back to full placement.
        if self.annotation_index.len() != self.annotations.len() {
            self.place();
            return true;
        }
        let Some(&index) = self.annotation_index.get(id) else {
            return true;
        };
        let Some((row, _)) = self.placed.get(index).copied().flatten() else {
            return true;
        };
        let mut old_below = Points::ZERO;
        let mut new_below = Points::ZERO;
        if let Some(indices) = self.row_annotations.get(&row) {
            for &idx in indices {
                let a = &self.annotations[idx];
                let below = if self.split && a.side == DiffSide::Old {
                    &mut old_below
                } else {
                    &mut new_below
                };
                self.placed[idx] = Some((row, *below));
                *below += self
                    .annotation_heights
                    .get(&a.id)
                    .copied()
                    .unwrap_or_default();
            }
        }
        let extra = old_below.max(new_below) + self.action_row_extra(row);
        self.geometry.set_extra(row, extra);
        true
    }

    /// The top of annotation `id`, `None` while it does not show (O(log N)).
    pub(crate) fn annotation_top(&self, id: &SharedString) -> Option<Points> {
        let &index = self.annotation_index.get(id)?;
        let (row, offset) = self.placed.get(index).copied().flatten()?;
        Some(self.geometry.top(row) + self.geometry.text_height(row) + offset)
    }

    /// The row showing line `line` of `side`, `None` while none does (it
    /// is collapsed).
    pub(crate) fn row_of(&self, side: DiffSide, line: usize) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| line_at(row, side) == Some(line))
    }

    /// The gutter's tint and line number on each side of a row.
    pub(crate) fn gutter_cells(&self, row: usize) -> Option<[(Tint, Option<usize>); 2]> {
        let &Row::Line { old, new, kind, .. } = self.rows.get(row)? else {
            return None;
        };
        let (old_tint, new_tint) = tints(kind);
        Some([
            (old_tint, old.map(|line| self.old.number(line))),
            (new_tint, new.map(|line| self.new.number(line))),
        ])
    }

    /// The code in a row on one side, or the row's unified code.
    pub(crate) fn cell(
        &mut self,
        row: usize,
        side: Option<DiffSide>,
        inline: DiffInline,
    ) -> Option<RowCell> {
        let Row::Line {
            old,
            new,
            kind,
            hunk,
        } = self.rows.get(row).cloned()?
        else {
            return None;
        };
        use layout::Kind;
        let (old_tint, new_tint) = tints(kind);
        let changed = match (old, new, kind) {
            (Some(o), Some(n), Kind::Modified) => self.inline_of(o, n, inline),
            // Unified rows show a pair's lines one over the other: the
            // words are those of the pair.
            (Some(o), None, Kind::Deleted) => match self.partner(hunk, Some(o), None) {
                Some(n) => self.inline_of(o, n, inline),
                None => Default::default(),
            },
            (None, Some(n), Kind::Added) => match self.partner(hunk, None, Some(n)) {
                Some(o) => self.inline_of(o, n, inline),
                None => Default::default(),
            },
            _ => Default::default(),
        };
        let side = side.unwrap_or(if new_tint == Tint::Filler {
            DiffSide::Old
        } else {
            DiffSide::New
        });
        Some(match side {
            DiffSide::Old => cell(&self.old, old, old_tint, &changed.0),
            DiffSide::New => cell(&self.new, new, new_tint, &changed.1),
        })
    }

    /// The line paired with old line `old` (or new line `new`) of hunk
    /// `hunk`: the other side's.
    fn partner(
        &mut self,
        hunk: Option<usize>,
        old: Option<usize>,
        new: Option<usize>,
    ) -> Option<usize> {
        let hunk = hunk?;
        let (old_text, new_text) = (&self.old.text, &self.new.text);
        let model = &self.model;
        let pairs = self
            .pairs
            .entry(hunk)
            .or_insert_with(|| HunkPairs::from_pairs(model.pairs(hunk, old_text, new_text)));
        pairs.partner(old, new)
    }

    fn inline_of(&mut self, old: usize, new: usize, inline: DiffInline) -> Changed {
        if self.inline_mode != inline {
            self.inline.clear();
            self.inline_mode = inline;
        }
        let mode = match inline {
            DiffInline::WordAlt => InlineMode::WordAlt,
            DiffInline::Word => InlineMode::Word,
            DiffInline::Char => InlineMode::Char,
            DiffInline::None => return Default::default(),
        };
        let (o, n) = (self.old.line(old), self.new.line(new));
        self.inline
            .entry((old, new))
            .or_insert_with(|| DiffModel::inline(o, n, mode))
            .clone()
    }

    /// The hunks, as the ref gives them.
    pub(crate) fn hunks(&self) -> Vec<DiffHunk> {
        let mut hunks = self
            .model
            .hunks
            .iter()
            .enumerate()
            .map(|(index, h)| DiffHunk {
                index: index as u32,
                old_start: h.old.start as u32,
                old_lines: h.old.len() as u32,
                new_start: h.new.start as u32,
                new_lines: h.new.len() as u32,
                ..Default::default()
            })
            .collect::<Vec<_>>();
        self.files.localize(&mut hunks);
        hunks
    }

    /// One hunk by index, localized to its file (for visible hunk actions,
    /// avoiding building and localizing every hunk on each scroll).
    pub(crate) fn hunk(&self, index: usize) -> Option<DiffHunk> {
        let h = self.model.hunks.get(index)?;
        let mut hunk = DiffHunk {
            index: index as u32,
            old_start: h.old.start as u32,
            old_lines: h.old.len() as u32,
            new_start: h.new.start as u32,
            new_lines: h.new.len() as u32,
            ..Default::default()
        };
        self.files.localize(std::slice::from_mut(&mut hunk));
        Some(hunk)
    }

    /// The width of a side's text box.
    pub(crate) fn text_width(&self, side: DiffSide) -> Points {
        let columns = match side {
            DiffSide::Old => self.old.columns,
            DiffSide::New => self.new.columns,
        };
        self.column * (columns + 2) as f32
    }

    /// The width of a number column.
    pub(crate) fn number_width(&self) -> Points {
        let last = self.old.last_number().max(self.new.last_number());
        number_column(self.column, last)
    }
}

/// The font as the platform draws the view's texts: the app's size and row
/// height grown by the user's text size, as the core grows every text's
/// (`fontScale`; a terminal's Cells stay as they are). Columns, rows and the
/// sides' widths are measured in it, so a line fits the box it is drawn in.
fn drawn_font(family: SharedString, size: Points, line_height: Points) -> Font {
    let scale = match crate::terminal::is_terminal() {
        true => 1.0,
        false => nsh_core::element::font_scale(),
    };
    Font {
        family,
        size: size * scale,
        line_height: crate::terminal::row_height(line_height * scale),
    }
}

fn clamp_inset_side(p: Points) -> Points {
    if p.0.is_finite() {
        p.max(Points::ZERO)
    } else {
        Points::ZERO
    }
}

pub(crate) fn clamp_inset(inset: EdgeInsets) -> EdgeInsets {
    EdgeInsets {
        top: clamp_inset_side(inset.top),
        right: clamp_inset_side(inset.right),
        bottom: clamp_inset_side(inset.bottom),
        left: clamp_inset_side(inset.left),
    }
}

/// The width of a number column up to the number `last`, at least two digits
/// wide, in columns of `column`.
fn number_column(column: Points, last: usize) -> Points {
    let digits = (last.max(1).ilog10() as usize + 1).max(2);
    // `column` is an average with a fraction; the platforms round a text's
    // measured width up, so the column holds its number with a point to spare
    // (exactly `digits` columns cut the number off).
    (column * digits as f32 + px(0.5)).ceil()
}

/// The cell of `line` of `side`.
fn cell(side: &Side, line: Option<usize>, tint: Tint, changed: &[Range<usize>]) -> RowCell {
    let Some(line) = line else {
        return RowCell {
            kind: Tint::Filler,
            spans: Vec::new(),
        };
    };
    let text = side.line(line);
    RowCell {
        kind: tint,
        spans: spans(text, &side.tokens(line), changed),
    }
}

/// `text` cut where its tokens or its changed ranges begin or end, tabs
/// expanded.
pub(crate) fn spans(
    text: &str,
    tokens: &[(Range<usize>, Token)],
    changed: &[Range<usize>],
) -> Vec<Span> {
    // Both sources give sorted, non-overlapping ranges. Merge their
    // boundaries, advancing each range only when it runs out.
    let mut token_cuts = tokens.iter().flat_map(|(r, _)| [r.start, r.end]).peekable();
    let mut change_cuts = changed.iter().flat_map(|r| [r.start, r.end]).peekable();
    let cuts = std::iter::from_fn(|| match (token_cuts.peek(), change_cuts.peek()) {
        (Some(a), Some(b)) if a <= b => token_cuts.next(),
        (_, Some(_)) => change_cuts.next(),
        _ => token_cuts.next(),
    });
    let (mut tokens, mut changed) = (tokens, changed);
    let mut out: Vec<Span> = Vec::new();
    let (mut start, mut column) = (0, 0);
    for end in cuts.chain([text.len()]) {
        if end <= start || !text.is_char_boundary(end) {
            continue;
        }
        while tokens.first().is_some_and(|(r, _)| r.end <= start) {
            tokens = &tokens[1..];
        }
        while changed.first().is_some_and(|r| r.end <= start) {
            changed = &changed[1..];
        }
        let token = tokens
            .first()
            .filter(|(r, _)| r.start <= start && end <= r.end)
            .map(|(_, t)| *t);
        let is_changed = changed
            .first()
            .is_some_and(|r| r.start <= start && end <= r.end);
        let mut piece = String::with_capacity(end - start);
        for c in text[start..end].chars() {
            if c == '\t' {
                let n = TAB - column % TAB;
                piece.extend(std::iter::repeat_n(' ', n));
                column += n;
            } else {
                piece.push(c);
                column += char_columns(c);
            }
        }
        match out.last_mut() {
            Some(last) if last.token == token && last.changed == is_changed => {
                last.text.push_str(&piece)
            }
            _ => out.push(Span {
                text: piece,
                token,
                changed: is_changed,
            }),
        }
        start = end;
    }
    out
}

/// The start of every line of `text` (a final line break starts none).
fn starts(text: &str) -> Vec<usize> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut out = vec![0];
    out.extend(
        text.match_indices('\n')
            .map(|(i, _)| i + 1)
            .filter(|i| *i < text.len()),
    );
    out
}

fn line_of<'a>(text: &'a str, starts: &[usize], line: usize) -> &'a str {
    let Some(&start) = starts.get(line) else {
        return "";
    };
    let end = starts.get(line + 1).map_or(text.len(), |next| next - 1);
    let line = &text[start..end.max(start)];
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

/// The line of `side` row `row` shows, `None` for none (a separator, the
/// filler beside a line the other side lacks).
pub(crate) fn line_at(row: &Row, side: DiffSide) -> Option<usize> {
    match (row, side) {
        (Row::Line { old, .. }, DiffSide::Old) => *old,
        (Row::Line { new, .. }, DiffSide::New) => *new,
        _ => None,
    }
}

/// The columns lines wrap at in a text box of `width` (less the room
/// around the text), `None` without `softWrap` or before the box laid out.
pub(crate) fn wrap_columns(soft_wrap: bool, width: Points, column: Points) -> Option<usize> {
    let room = width - px(2.0 * super::view::PAD);
    if !soft_wrap || room <= Points::ZERO || column <= Points::ZERO {
        return None;
    }
    Some(((room / column).floor() as usize).max(1))
}

/// `line` with its tabs expanded, as its spans show it.
pub(crate) fn expand_tabs(line: &str) -> std::borrow::Cow<'_, str> {
    if !line.contains('\t') {
        return line.into();
    }
    let mut out = String::with_capacity(line.len() + TAB);
    let mut column = 0;
    for c in line.chars() {
        if c == '\t' {
            let n = TAB - column % TAB;
            out.extend(std::iter::repeat_n(' ', n));
            column += n;
        } else {
            out.push(c);
            column += char_columns(c);
        }
    }
    out.into()
}

fn display_columns(line: &str) -> usize {
    let mut column = 0;
    for c in line.chars() {
        column += if c == '\t' {
            TAB - column % TAB
        } else {
            char_columns(c)
        };
    }
    column
}

/// The columns of `0` that `c` takes: two for wide characters (CJK,
/// fullwidth forms, emoji), none for combining marks, else one. Fonts draw
/// a wide character about as wide as two narrow ones; counting it as one
/// would make a side's box narrower than its text, which then wraps over
/// the rows below it.
pub(crate) fn char_columns(c: char) -> usize {
    unicode_width::UnicodeWidthChar::width(c).unwrap_or(0)
}

/// The diff view's controller: a clone shares everything.
#[derive(Clone)]
pub(crate) struct Dv {
    pub(crate) st: Rc<RefCell<State>>,
    pub(crate) props: DiffViewProps,
    cx: Scope<DiffViewEvent>,
    owner: Owner,
    /// The rows changed (texts, layout, expansions).
    pub(crate) rev: Signal<u64>,
    /// Highlighting progressed.
    pub(crate) hl_rev: Signal<u64>,
    pub(crate) content_scroll_y: Signal<Points>,
    pub(crate) viewport: Signal<Size<Points>>,
    highlighting: Rc<Cell<bool>>,
    /// The stats reported last (`onStatsChange`).
    reported: Rc<Cell<Option<DiffStats>>>,
    pub(crate) vscroll: ElementRef,
    /// The rows moved without changing (wrapping, annotations' heights).
    pub(crate) geo: Signal<u64>,
    /// Whether an annotation layout burst has scheduled a coalesced `geo` bump.
    pub(crate) geo_pending: Rc<Cell<bool>>,
    /// The lines selected on the line numbers.
    pub(crate) selection: Signal<Option<DiffLineRange>>,
    /// The press selecting lines, while it lasts.
    pub(crate) line_drag: Rc<Cell<Option<super::review::LineDrag>>>,
    /// Where a Shift-press extends the selection from: its side and line.
    pub(crate) anchor: Rc<Cell<Option<(DiffSide, usize)>>>,
    /// The row and side the pointer is over.
    pub(crate) hover: Signal<Option<(usize, DiffSide)>>,
    /// What the pointer is in, by row and part (gutter, text, the add
    /// control): it leaves one before or after it enters the next.
    pub(crate) hover_keys: Rc<RefCell<Vec<(usize, super::review::HoverPart)>>>,
    /// The sides' horizontal scroll views (split): old, new.
    pub(crate) hscroll: [ElementRef; 2],
    /// Where the sides scrolled to last, horizontally.
    pub(crate) hscroll_x: Rc<Cell<Points>>,
    /// The last navigation, while the view stays where it went.
    pub(crate) nav: Rc<Cell<Option<super::review::Nav>>>,
    /// The rows made last.
    rows_window: crate::window::RowWindow,
    /// A jump the ref asked for before the first layout, made once the
    /// view has a size and its rows their wrapped heights.
    pending_jump: Rc<RefCell<Option<Jump>>>,
}

/// Where the ref asked to scroll before the first layout.
#[derive(Debug, Clone)]
enum Jump {
    File(String),
    Hunk(usize),
}

impl Dv {
    pub(crate) fn new(props: DiffViewProps, cx: Scope<DiffViewEvent>) -> Dv {
        // Untracked as the props: `follow_props` measures again on a change.
        let font = untracked(|| {
            drawn_font(
                font_family(props.font_family.get_untracked()),
                props.font_size.get_untracked(),
                props.line_height.get_untracked(),
            )
        });
        let column = crate::editor::controller::text_width(&font.css(), "0");
        let dv = Dv {
            st: Rc::new(RefCell::new(State::new(font, column))),
            props,
            cx,
            owner: Owner::current(),
            rev: signal(0),
            hl_rev: signal(0),
            content_scroll_y: signal(px(0.0)),
            viewport: signal(Size::default()),
            highlighting: Rc::new(Cell::new(false)),
            reported: Rc::default(),
            vscroll: element_ref(),
            geo: signal(0),
            geo_pending: Rc::default(),
            selection: signal(None),
            line_drag: Rc::default(),
            anchor: Rc::default(),
            hover: signal(None),
            hover_keys: Rc::default(),
            hscroll: [element_ref(), element_ref()],
            hscroll_x: Rc::default(),
            nav: Rc::default(),
            rows_window: Default::default(),
            pending_jump: Rc::default(),
        };
        dv.follow_props();
        dv.report_scroll();
        dv.report_hunk_bounds();
        dv
    }

    fn bump(&self) {
        self.geo_pending.set(false);
        self.rev.update(|r| *r += 1);
    }

    /// Keeps the parser and its task alive through prop and view updates.
    pub(crate) fn spawn(&self, task: impl Future<Output = ()> + 'static) {
        self.owner.run(|| {
            spawn(task);
        });
    }

    /// Reports `event`.
    pub(crate) fn emit(&self, event: DiffViewEvent) {
        self.cx.emit(event);
    }

    fn follow_props(&self) {
        let dv = self.clone();
        effect(move || {
            // The user's text size (`fontScale`) too: the texts grow with it.
            let font = drawn_font(
                font_family(dv.props.font_family.get()),
                dv.props.font_size.get(),
                dv.props.line_height.get(),
            );
            {
                let mut st = dv.st.borrow_mut();
                st.column = crate::editor::controller::text_width(&font.css(), "0");
                st.font = font;
                let soft_wrap = dv.props.soft_wrap.get_untracked();
                st.wrap_columns = wrap_columns(soft_wrap, st.text_box, st.column);
                st.measure_rows();
            }
            dv.bump();
        });
        let dv = self.clone();
        effect(move || {
            let rows =
                crate::terminal::is_terminal() && dv.props.render_hunk_actions.get().is_some();
            {
                let mut st = dv.st.borrow_mut();
                if st.action_rows == rows {
                    return;
                }
                st.action_rows = rows;
                st.place();
            }
            dv.bump();
        });
        let dv = self.clone();
        effect(move || {
            let old = dv.props.old_value.get();
            let new = dv.props.new_value.get();
            let patch_text = dv.props.patch.get();
            let language = dv.props.language.get();
            let ignore_whitespace = dv.props.ignore_whitespace.get();
            let (model_changed, syntax_changed) = {
                let mut st = dv.st.borrow_mut();
                let (model_changed, syntax_changed) = match (old, new, patch_text) {
                    (None, None, Some(text)) => {
                        let joined = files::join(
                            &text,
                            language.as_ref().map(|l| l.as_str()),
                            ignore_whitespace,
                        );
                        let name = language.map(|l| l.to_string()).or(joined.path.clone());
                        let syntax_changed =
                            st.set_syntax(languages::resolve(name.as_deref().unwrap_or("")).1);
                        st.set_patch(joined, ignore_whitespace);
                        (true, syntax_changed)
                    }
                    (old, new, _) => {
                        let name = language.as_ref().map_or("", |l| l.as_str());
                        let syntax_changed = st.set_syntax(languages::resolve(name).1);
                        let model_changed = st.set_texts(
                            old.as_ref().map_or("", |text| text.as_str()),
                            new.as_ref().map_or("", |text| text.as_str()),
                            ignore_whitespace,
                        );
                        (model_changed, syntax_changed)
                    }
                };
                if model_changed {
                    st.relayout(&dv.props);
                }
                (model_changed, syntax_changed)
            };
            if model_changed {
                dv.bump();
                untracked(|| dv.texts_changed());
            } else if syntax_changed {
                dv.hl_rev.update(|r| *r += 1);
            }
            if model_changed || dv.reported.get().is_none() {
                dv.report_stats();
            }
            if model_changed || syntax_changed {
                dv.load_syntaxes();
            }
        });
        let dv = self.clone();
        effect(move || {
            dv.props.layout.get();
            dv.props.context_lines.get();
            dv.props.expand_all.get();
            dv.props.soft_wrap.get();
            dv.props.render_file_header.get();
            dv.st.borrow_mut().relayout(&dv.props);
            dv.bump();
        });
        let dv = self.clone();
        effect(move || {
            let annotations = dv.props.annotations.get();
            {
                let mut st = dv.st.borrow_mut();
                st.annotations = annotations;
                st.place();
            }
            dv.bump();
        });
    }

    pub(crate) fn content_inset(&self) -> EdgeInsets {
        clamp_inset(self.props.content_inset.get())
    }

    pub(crate) fn content_inset_untracked(&self) -> EdgeInsets {
        clamp_inset(self.props.content_inset.get_untracked())
    }

    /// The rows in view, and a few around them.
    pub(crate) fn visible_rows(&self) -> Range<usize> {
        self.geo.get();
        let st = self.st.borrow();
        let lh = st.font.line_height.max(px(1.0));
        let y = (self.content_scroll_y.get() - self.content_inset().top).max(Points::ZERO);
        let height = self.viewport.get().height.max(lh * 40.0);
        let visible = st.geometry.range(y, height, 0);
        self.rows_window.rows(visible, st.geometry.rows())
    }

    // The ref.

    pub(crate) fn hunks(&self) -> Vec<DiffHunk> {
        self.st.borrow().hunks()
    }

    pub(crate) fn stats(&self) -> DiffStats {
        DiffStats::of(&self.st.borrow().model)
    }

    /// Reports the stats when they changed.
    fn report_stats(&self) {
        let stats = self.stats();
        if self.reported.replace(Some(stats)) != Some(stats) {
            self.cx.emit(DiffViewEvent::StatsChange(stats));
        }
    }

    // A ref's command cannot throw: a change, gap or file the diff does
    // not have does nothing and is logged.

    fn has_hunk(&self, method: &str, index: usize) -> bool {
        let count = self.st.borrow().model.hunks.len();
        if index >= count {
            log::warn!("DiffView.{method}: change {index} out of range (the diff has {count})");
        }
        index < count
    }

    fn has_gap(&self, method: &str, gap: usize) -> bool {
        let count = self.st.borrow().model.hunks.len() + 1;
        if gap >= count {
            log::warn!("DiffView.{method}: separator {gap} out of range (the diff has {count})");
        }
        gap < count
    }

    fn has_file(&self, method: &str, path: &str) -> bool {
        let has = self.st.borrow().files.index(path).is_some();
        if !has {
            log::warn!("DiffView.{method}: no file `{path}` in the diff");
        }
        has
    }

    pub(crate) fn go_to_hunk(&self, index: usize) {
        if !self.has_hunk("goToHunk", index) {
            return;
        }
        let collapsed = self.st.borrow().files.collapsed_file_of_hunk(index);
        if let Some(path) = collapsed {
            self.set_file_collapsed(&path, Some(false));
        }
        if self.wait_for_layout(Jump::Hunk(index)) {
            return;
        }
        self.scroll_to_hunk(index, true);
    }

    /// Scrolls hunk `index` to the top, with an animation or at once.
    fn scroll_to_hunk(&self, index: usize, animated: bool) {
        let y = {
            let st = self.st.borrow();
            let Some(row) = layout::hunk_row(&st.rows, index) else {
                return;
            };
            st.geometry.top(row)
        };
        self.scroll_to_y(y, Some(index), animated);
    }

    pub(crate) fn revert_hunk(&self, index: usize) {
        if !self.has_hunk("revertHunk", index) {
            return;
        }
        let change = {
            let st = self.st.borrow();
            let Some(hunk) = st.model.hunks.get(index) else {
                return;
            };
            DiffChange {
                old_value: st.old.text.clone(),
                new_value: model::revert_hunk(&st.old.text, &st.new.text, hunk),
            }
        };
        self.changed(change);
    }

    pub(crate) fn accept_hunk(&self, index: usize) {
        if !self.has_hunk("acceptHunk", index) {
            return;
        }
        let change = {
            let st = self.st.borrow();
            let Some(hunk) = st.model.hunks.get(index) else {
                return;
            };
            DiffChange {
                old_value: model::accept_hunk(&st.old.text, &st.new.text, hunk),
                new_value: st.new.text.clone(),
            }
        };
        self.changed(change);
    }

    /// Shows `change`'s texts at once (the app sets them as the props
    /// after `onChange`, which changes nothing then) and reports them.
    fn changed(&self, change: DiffChange) {
        if self.st.borrow().patch {
            // A patch's texts are excerpts: there is nothing to revert in.
            return;
        }
        {
            let mut st = self.st.borrow_mut();
            let ignore_whitespace = st.ignore_whitespace;
            st.set_texts(&change.old_value, &change.new_value, ignore_whitespace);
            st.relayout(&self.props);
        }
        self.bump();
        self.load_syntaxes();
        self.cx.emit(DiffViewEvent::Change(change));
        self.texts_changed();
        self.report_stats();
    }

    pub(crate) fn expand(&self, gap: usize, direction: DiffExpand, lines: usize) {
        if !self.has_gap("expand", gap) {
            return;
        }
        {
            let mut st = self.st.borrow_mut();
            match direction {
                DiffExpand::All => st.expansions.expand_gap(gap),
                DiffExpand::Up => st.expansions.expand(gap, true, lines),
                DiffExpand::Down => st.expansions.expand(gap, false, lines),
            }
            st.relayout(&self.props);
        }
        self.bump();
        self.schedule_highlight();
    }

    pub(crate) fn expand_everything(&self) {
        {
            let mut st = self.st.borrow_mut();
            let gaps = st.model.hunks.len() + 1;
            for gap in 0..gaps {
                st.expansions.expand_gap(gap);
            }
            st.relayout(&self.props);
        }
        self.bump();
        self.schedule_highlight();
    }

    pub(crate) fn collapse_all(&self) {
        {
            let mut st = self.st.borrow_mut();
            st.expansions.clear();
            st.relayout(&self.props);
        }
        self.bump();
    }

    // Files.

    pub(crate) fn files(&self) -> Vec<DiffFile> {
        self.st.borrow().files.list()
    }

    /// Collapses, expands or toggles (`None`) the file at `path`, and
    /// reports it when that changed it.
    pub(crate) fn set_file_collapsed(&self, path: &str, collapsed: Option<bool>) {
        let method = match collapsed {
            Some(true) => "collapseFile",
            Some(false) => "expandFile",
            None => "toggleFile",
        };
        if !self.has_file(method, path) {
            return;
        }
        let file = {
            let mut st = self.st.borrow_mut();
            let Some(file) = st.files.set_collapsed(path, collapsed) else {
                return;
            };
            st.relayout(&self.props);
            file
        };
        self.bump();
        self.schedule_highlight();
        self.cx.emit(DiffViewEvent::FileToggle(file));
    }

    pub(crate) fn scroll_to_file(&self, path: &str) {
        if !self.has_file("scrollToFile", path) {
            return;
        }
        if self.wait_for_layout(Jump::File(path.to_string())) {
            return;
        }
        self.scroll_to_file_top(path, true);
    }

    /// Scrolls file `path`'s header to the top, with an animation or at
    /// once.
    fn scroll_to_file_top(&self, path: &str, animated: bool) {
        let y = {
            let st = self.st.borrow();
            let Some(row) = st
                .files
                .index(path)
                .and_then(|index| files::file_row(&st.rows, index))
            else {
                return;
            };
            st.geometry.top(row)
        };
        self.scroll_to_y(y, None, animated);
    }

    /// Keeps `jump` for the first layout while the view has none: the ref
    /// reaches an app as the view mounts, before it has a size or its rows
    /// their wrapped heights. The last jump asked for is made. `true` when
    /// kept.
    fn wait_for_layout(&self, jump: Jump) -> bool {
        if self.laid_out() {
            *self.pending_jump.borrow_mut() = None;
            return false;
        }
        *self.pending_jump.borrow_mut() = Some(jump);
        true
    }

    /// The view has a height to scroll in.
    fn laid_out(&self) -> bool {
        self.viewport.get_untracked().height > Points::ZERO
    }

    /// Forgets a jump waiting for the first layout.
    pub(crate) fn drop_pending_jump(&self) {
        *self.pending_jump.borrow_mut() = None;
    }

    /// Makes the jump asked for before the first layout, now that the view
    /// is laid out: at once, after this layout's handlers, which wrap the
    /// rows to the text's width.
    pub(crate) fn jump_pending(&self) {
        if self.pending_jump.borrow().is_none() || !self.laid_out() {
            return;
        }
        let dv = self.clone();
        nsh_core::element::after_render(move || {
            // The view can be taken down in the same update.
            if dv.viewport.try_get().is_none() {
                return;
            }
            let Some(jump) = dv.pending_jump.borrow_mut().take() else {
                return;
            };
            match jump {
                // The rows can have changed since: look them up again.
                Jump::File(path) if dv.st.borrow().files.index(&path).is_some() => {
                    dv.scroll_to_file_top(&path, false)
                }
                Jump::Hunk(index) if index < dv.st.borrow().model.hunks.len() => {
                    dv.scroll_to_hunk(index, false)
                }
                _ => {}
            }
        });
    }

    // Highlighting.

    fn load_syntaxes(&self) {
        if !self.st.borrow().highlighted() {
            return;
        }
        if self.st.borrow().ready() {
            self.st.borrow_mut().make_highlighters();
            self.schedule_highlight();
            return;
        }
        let dv = self.clone();
        self.spawn(async move {
            Highlighter::load_async().await;
            dv.st.borrow_mut().make_highlighters();
            dv.schedule_highlight();
        });
    }

    /// Highlights both sides up to the last lines in view (and on past
    /// them), off the engine thread; lines in view far past the parse are
    /// guessed first.
    pub(crate) fn schedule_highlight(&self) {
        if self.highlighting.replace(true) {
            return;
        }
        let dv = self.clone();
        self.spawn(async move {
            loop {
                let work = {
                    let rows = untracked(|| dv.visible_rows());
                    let mut st = dv.st.borrow_mut();
                    let st = &mut *st;
                    // The first and last line of each side in view and, for
                    // a patch's files, of each of its visible segments. The
                    // segment ranges stay separate: joining them into one
                    // range would reach through every collapsed file between
                    // two visible files.
                    let (mut old_lines, mut new_lines) = ((usize::MAX, 0), (usize::MAX, 0));
                    let (mut old_segment_lines, mut new_segment_lines) = (Vec::new(), Vec::new());
                    for row in &st.rows[rows.start.min(st.rows.len())..rows.end.min(st.rows.len())]
                    {
                        if let Row::Line { old, new, .. } = row {
                            for (line, lines, segments, segment_lines) in [
                                (
                                    old,
                                    &mut old_lines,
                                    &st.old.segments,
                                    &mut old_segment_lines,
                                ),
                                (
                                    new,
                                    &mut new_lines,
                                    &st.new.segments,
                                    &mut new_segment_lines,
                                ),
                            ] {
                                if let Some(line) = *line {
                                    lines.0 = lines.0.min(line);
                                    lines.1 = lines.1.max(line);
                                    if !segments.is_empty() {
                                        touch_segment_line(segment_lines, segments, line);
                                    }
                                }
                            }
                        }
                    }
                    // By side and, for a patch's files, segment.
                    let mut work = Vec::new();
                    for (index, (side, lines, segment_lines)) in [
                        (&mut st.old, old_lines, old_segment_lines),
                        (&mut st.new, new_lines, new_segment_lines),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        if !side.segments.is_empty() {
                            if !segment_lines.is_empty() {
                                for (segment, guess, job) in
                                    files::work(&mut side.segments, &segment_lines)
                                {
                                    work.push((index, Some(segment), guess, job));
                                }
                            }
                            continue;
                        }
                        let last = lines.1;
                        let first = lines.0.min(last);
                        let start = first.saturating_sub(GUESS_CONTEXT);
                        let start_offset = side.starts.get(start).copied().unwrap_or(0);
                        if let Some(h) = &mut side.highlighter {
                            let guess = (first > h.frontier().saturating_add(GUESS_DISTANCE))
                                .then(|| h.guess(&side.rope, start, start_offset, last))
                                .flatten();
                            let job = h.job(&side.rope, last + LOOKAHEAD, SLICE);
                            if guess.is_some() || job.is_some() {
                                work.push((index, None, guess, job));
                            }
                        }
                    }
                    work
                };
                if work.is_empty() {
                    break;
                }
                let done = off_thread(move || {
                    work.into_iter()
                        .map(|(index, segment, guess, job)| {
                            (index, segment, guess.map(|g| g.run()), job.map(|j| j.run()))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
                let mut changed = false;
                {
                    let mut st = dv.st.borrow_mut();
                    let st = &mut *st;
                    for (index, segment, guessed, done) in done {
                        let side = if index == 0 { &mut st.old } else { &mut st.new };
                        if let Some(segment) = segment {
                            changed |= files::finish(&mut side.segments, segment, guessed, done);
                            continue;
                        }
                        let Some(h) = &mut side.highlighter else {
                            continue;
                        };
                        if let Some(guessed) = guessed {
                            changed |= !h.guessed(guessed).is_empty();
                        }
                        if let Some(done) = done {
                            changed |= !h.finish(done).0.is_empty();
                        }
                    }
                }
                if changed {
                    dv.hl_rev.update(|r| *r += 1);
                }
                #[cfg(target_arch = "wasm32")]
                next_frame().await;
            }
            dv.highlighting.set(false);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "highlight")]
    fn test_state() -> State {
        State::new(
            Font {
                family: "monospace".into(),
                size: px(12.0),
                line_height: px(18.0),
            },
            px(8.0),
        )
    }

    #[cfg(feature = "highlight")]
    fn parse(side: &mut Side) {
        let lines = side.lines();
        let highlighter = side.highlighter.as_mut().unwrap();
        assert!(
            highlighter
                .highlight(&side.rope, lines, std::time::Duration::MAX)
                .1
        );
    }

    #[cfg(feature = "highlight")]
    fn rust_diff(old: &str, new: &str) -> State {
        let mut state = test_state();
        state.syntax = Syntax::builtin("rs");
        state.set_texts(old, new, false);
        state.make_highlighters();
        for side in [&mut state.old, &mut state.new] {
            parse(side);
        }
        state
    }

    #[cfg(feature = "highlight")]
    #[test]
    fn hunk_changes_keep_visible_tokens_before_the_next_parse() {
        let old = "let head = 1;\nlet tail = 2;\n";
        let new = "let head = 9;\nlet inserted = 3;\nlet tail = 2;\n";
        for accept in [false, true] {
            let mut state = rust_diff(old, new);
            let hunk = &state.model.hunks[0];
            let head = state.old.tokens(0);
            let tail = state.old.tokens(1);
            assert!(!head.is_empty() && !tail.is_empty());
            let (old, new, tail_line) = if accept {
                (model::accept_hunk(old, new, hunk), new.into(), 2)
            } else {
                (old.into(), model::revert_hunk(old, new, hunk), 1)
            };
            state.set_texts(&old, &new, false);
            for side in [&state.old, &state.new] {
                assert_eq!(side.tokens(tail_line), tail);
                assert!(side.tokens(0).iter().any(|(range, _)| range.start == 0));
            }
        }
    }

    #[cfg(feature = "highlight")]
    #[test]
    fn new_props_keep_tokens_between_edits_and_match_a_fresh_parse() {
        let before = "let first = \"兄\";\r\nlet kept = 2;\r\nlet dropped = 3;\r\nlet last = 4;";
        let after = "let first = \"光\";\r\nlet kept = 2;\r\nlet last = 5;\r\n";
        let mut state = rust_diff(before, before);
        let kept = state.new.tokens(1);
        assert!(!kept.is_empty());
        assert!(state.set_texts(before, after, false));
        assert_eq!(state.new.tokens(1), kept);
        assert_eq!(state.new.rope, after);
        assert!(!state.set_texts(before, after, false));
        parse(&mut state.new);
        let fresh = rust_diff(before, after);
        for line in 0..state.new.lines() {
            assert_eq!(
                state.new.tokens(line),
                fresh.new.tokens(line),
                "line {line}"
            );
        }
    }

    #[cfg(feature = "highlight")]
    #[test]
    fn line_deletion_keeps_the_shifted_line_colored_while_a_job_is_out() {
        let before = "let deleted = 0;\nlet kept = 1;\n";
        let after = "let kept = 1;\n";
        let mut state = rust_diff(before, before);
        let kept = state.new.tokens(1);
        let worker = state.new.highlighter.as_mut().unwrap();
        let job = worker
            .job(&state.new.rope, 10, std::time::Duration::MAX)
            .unwrap();
        assert!(state.set_texts(before, after, false));
        assert_eq!(state.new.tokens(0), kept);
        state.new.highlighter.as_mut().unwrap().finish(job.run());
        parse(&mut state.new);
        assert_eq!(state.new.tokens(0), kept);
    }

    #[cfg(feature = "highlight")]
    #[test]
    fn empty_texts_whitespace_and_language_changes_keep_their_meaning() {
        let code = "let value = 1;";
        let indented = "  let value = 1;";
        let mut state = rust_diff(code, code);
        let tokens = state.old.tokens(0);
        assert!(state.set_texts(code, indented, true));
        assert!(state.model.hunks.is_empty());
        assert_eq!(state.old.tokens(0), tokens);
        assert!(state.set_texts("", "", true));
        parse(&mut state.new);
        assert!(state.set_texts("", code, true));
        parse(&mut state.new);
        assert_eq!(state.new.tokens(0), tokens);
        assert!(state.set_syntax(Syntax::Plain));
        state.make_highlighters();
        assert!(state.new.tokens(0).is_empty());
    }

    #[test]
    fn spans_follow_interleaved_changes_tokens_and_plain_gaps() {
        let tokens = [
            (0..5, Token::Title),
            (6..7, Token::Number),
            (7..8, Token::Number),
        ];
        let runs = spans("中ab\t42!", &tokens, &[3..4, 5..7]);
        let pieces: Vec<_> = runs
            .iter()
            .map(|s| (s.text.as_str(), s.token, s.changed))
            .collect();
        assert_eq!(
            pieces,
            [
                ("中", Some(Token::Title), false),
                ("a", Some(Token::Title), true),
                ("b", Some(Token::Title), false),
                ("    ", None, true),
                ("4", Some(Token::Number), true),
                ("2", Some(Token::Number), false),
                ("!", None, false),
            ]
        );
        // An invalid byte boundary never splits the character there.
        let runs = spans("中ab", &[(1..4, Token::Title)], &[0..2, 3..5]);
        assert_eq!(runs[0].text, "中");
        assert_eq!(runs[0].token, None);
        assert!(!runs[0].changed);
    }

    #[test]
    #[ignore]
    fn bench_diff_spans() {
        let text = "x,".repeat(4_000);
        let tokens: Vec<_> = (0..text.len())
            .step_by(2)
            .map(|i| (i..i + 1, Token::Attr))
            .collect();
        let changed: Vec<_> = (0..text.len()).step_by(8).map(|i| i..i + 3).collect();
        let start = std::time::Instant::now();
        let runs = spans(&text, &tokens, &changed);
        eprintln!("spans 4000: {:?}", start.elapsed());
        assert_eq!(runs.len(), text.len());
        assert_eq!(runs.iter().filter(|s| s.changed).count(), 3_000);
    }

    #[test]
    fn lines_and_spans() {
        let text = "a\n\tb\n";
        let starts = starts(text);
        assert_eq!(starts, vec![0, 2]);
        assert_eq!(line_of(text, &starts, 1), "\tb");
        assert_eq!(display_columns("\tb"), 5);
        let changed = vec![Range { start: 1, end: 2 }];
        let spans = spans("ab\tc", &[], &changed);
        let texts: Vec<_> = spans.iter().map(|s| (s.text.as_str(), s.changed)).collect();
        assert_eq!(texts, vec![("a", false), ("b", true), ("  c", false)]);
    }

    #[test]
    fn wide_characters_take_two_columns() {
        assert_eq!(display_columns("a中文"), 5);
        assert_eq!(display_columns("中\tb"), 5);
        assert_eq!(expand_tabs("中\tb"), "中  b");
        let side = Side::new("中文\nab\n".to_string(), Vec::new());
        assert_eq!(side.columns, 4);
    }

    #[test]
    fn a_number_column_holds_its_number_with_room_to_spare() {
        // Menlo's `0` at 12 points: 7.2, which the numbers below would just
        // not fit in, as #804 showed on iOS, at exactly their digits' columns.
        for (last, digits, width) in [
            (9, 2, 15.0),
            (11, 2, 15.0),
            (101, 3, 23.0),
            (1001, 4, 30.0),
            (10001, 5, 37.0),
        ] {
            let got = number_column(px(7.2), last);
            assert_eq!(got, px(width), "up to {last}");
            assert!(got >= px(7.2) * digits as f32 + px(0.5), "up to {last}");
        }
    }

    #[test]
    fn numbers_follow_a_patch() {
        let side = Side::new("a\nb\nc\n".to_string(), vec![(0, 10), (2, 40)]);
        assert_eq!(side.number(0), 10);
        assert_eq!(side.number(1), 11);
        assert_eq!(side.number(2), 40);
        let plain = Side::new("a\nb".to_string(), Vec::new());
        assert_eq!(plain.lines(), 2);
        assert_eq!(plain.number(1), 2);
    }

    #[test]
    fn partner_indexes_paired_lines_in_both_directions() {
        let old = "let alpha = 1;\nlet beta = 2;\nonly_old();\n";
        let new = "let alpha = 10;\nlet beta = 20;\n";
        let model = DiffModel::compute(old, new);
        let pairs = HunkPairs::from_pairs(model.pairs(0, old, new));
        assert_eq!(pairs.partner(Some(0), None), Some(0));
        assert_eq!(pairs.partner(Some(1), None), Some(1));
        assert_eq!(pairs.partner(Some(2), None), None);
        assert_eq!(pairs.partner(None, Some(0)), Some(0));
        assert_eq!(pairs.partner(None, Some(1)), Some(1));
        assert_eq!(pairs.partner(None, None), None);
    }

    /// `cargo test --release -p nsh-base --lib bench_diff_partner -- --ignored
    /// --nocapture`: `State::partner` lookups across a 5 000-line unified-mode
    /// modified hunk (10 000 unified rows) and a 60-row viewport slice.
    #[test]
    #[ignore]
    fn bench_diff_partner() {
        use std::{fmt::Write, hint::black_box, time::Instant};

        let n_lines = 5_000usize;
        let mut old = String::with_capacity(n_lines * 32);
        let mut new = String::with_capacity(n_lines * 32);
        for i in 0..n_lines {
            let _ = writeln!(old, "let value_{i:04} = old_val_{i:04};");
            let _ = writeln!(new, "let value_{i:04} = new_val_{i:04};");
        }
        let model = DiffModel::compute(&old, &new);
        assert_eq!(model.hunks.len(), 1);

        let mut state = State {
            old: Side::new(old, Vec::new()),
            new: Side::new(new, Vec::new()),
            model,
            rows: Vec::new(),
            expansions: Expansions::default(),
            patch: false,
            font: Font {
                family: "monospace".into(),
                size: px(12.0),
                line_height: px(18.0),
            },
            column: px(8.0),
            syntax: Syntax::Plain,
            inline: HashMap::new(),
            inline_mode: DiffInline::default(),
            pairs: Default::default(),
            geometry: Geometry::default(),
            split: false,
            text_box: Points::ZERO,
            wrap_columns: None,
            row_lines: Vec::new(),
            annotations: Vec::new(),
            placed: Vec::new(),
            annotation_index: FxHashMap::default(),
            row_annotations: FxHashMap::default(),
            annotation_heights: HashMap::new(),
            files: Files::default(),
            ignore_whitespace: false,
            action_rows: false,
        };

        let mut cold_times = Vec::new();
        for _ in 0..5 {
            state.pairs.clear();
            let t0 = Instant::now();
            let mut sum = 0usize;
            for i in 0..n_lines {
                if let Some(p) = state.partner(Some(0), Some(i), None) {
                    sum += p;
                }
            }
            for i in 0..n_lines {
                if let Some(p) = state.partner(Some(0), None, Some(i)) {
                    sum += p;
                }
            }
            cold_times.push(t0.elapsed());
            black_box(sum);
        }
        cold_times.sort();
        let cold_med = cold_times[cold_times.len() / 2];

        let mut warm_all_times = Vec::new();
        for _ in 0..7 {
            let t0 = Instant::now();
            let mut sum = 0usize;
            for i in 0..n_lines {
                if let Some(p) = state.partner(Some(0), Some(i), None) {
                    sum += p;
                }
            }
            for i in 0..n_lines {
                if let Some(p) = state.partner(Some(0), None, Some(i)) {
                    sum += p;
                }
            }
            warm_all_times.push(t0.elapsed());
            black_box(sum);
        }
        warm_all_times.sort();
        let warm_all_med = warm_all_times[warm_all_times.len() / 2];

        let mut frame_times = Vec::new();
        for _ in 0..21 {
            let t0 = Instant::now();
            let mut sum = 0usize;
            for i in 2500..2530 {
                if let Some(p) = state.partner(Some(0), Some(i), None) {
                    sum += p;
                }
                if let Some(p) = state.partner(Some(0), None, Some(i)) {
                    sum += p;
                }
            }
            frame_times.push(t0.elapsed());
            black_box(sum);
        }
        frame_times.sort();
        let frame_med = frame_times[frame_times.len() / 2];

        println!(
            "diff partner ({n_lines} modified lines, 10k unified rows): cold {:.3}ms, warm all {:.3}ms, 60-row frame {:.4}ms",
            cold_med.as_secs_f64() * 1000.0,
            warm_all_med.as_secs_f64() * 1000.0,
            frame_med.as_secs_f64() * 1000.0,
        );
    }

    fn layout_state(st: &mut State) {
        let options = Options {
            layout: if st.split {
                Layout::Split
            } else {
                Layout::Unified
            },
            context: 3,
            expand_all: true,
            headers: Vec::new(),
        };
        st.rows = layout::rows(
            &st.model,
            &st.old.text,
            &st.new.text,
            &options,
            &st.expansions,
        );
        st.measure_rows();
    }

    #[test]
    fn incremental_annotation_height_matches_full_place() {
        let mut old = String::new();
        let mut new = String::new();
        for i in 0..80 {
            old.push_str(&format!("old line {i}\n"));
            if i % 10 == 3 {
                new.push_str(&format!("changed line {i}\n"));
            } else {
                new.push_str(&format!("old line {i}\n"));
            }
        }
        let font = Font {
            family: "monospace".into(),
            size: px(14.0),
            line_height: px(20.0),
        };
        for &(split, action_rows) in &[(true, false), (false, false), (true, true), (false, true)] {
            let mut st = State::new(font.clone(), px(8.0));
            st.split = split;
            st.action_rows = action_rows;
            st.set_texts(&old, &new, false);
            layout_state(&mut st);

            // Place multiple annotations, including stacked on the same row and both sides.
            st.annotations = vec![
                DiffAnnotation {
                    id: "a1".into(),
                    side: DiffSide::Old,
                    line: 3,
                    ..Default::default()
                },
                DiffAnnotation {
                    id: "a2".into(),
                    side: DiffSide::New,
                    line: 3,
                    ..Default::default()
                },
                DiffAnnotation {
                    id: "a3".into(),
                    side: DiffSide::New,
                    line: 3,
                    ..Default::default()
                },
                DiffAnnotation {
                    id: "a4".into(),
                    side: DiffSide::New,
                    line: 23,
                    ..Default::default()
                },
            ];
            st.place();
            let updates = [
                ("a1", px(40.0)),
                ("a2", px(60.0)),
                ("a3", px(30.0)),
                ("a4", px(55.0)),
                ("a2", px(90.0)),
            ];
            for (id, height) in updates {
                let id = SharedString::from(id);
                assert!(st.update_annotation_height(&id, height));
                let mut ref_st = State::new(font.clone(), px(8.0));
                ref_st.split = split;
                ref_st.action_rows = action_rows;
                ref_st.set_texts(&old, &new, false);
                layout_state(&mut ref_st);
                ref_st.annotations = st.annotations.clone();
                ref_st.annotation_heights = st.annotation_heights.clone();
                ref_st.place();
                assert_eq!(st.geometry, ref_st.geometry);
                for a in &st.annotations {
                    assert_eq!(
                        st.annotation_top(&a.id),
                        ref_st.annotation_top(&a.id),
                        "split={split} action_rows={action_rows} id={}",
                        a.id
                    );
                }
            }
        }
    }

    /// Run with `cargo test --release -p nsh-base --lib diff::controller::tests::bench_diff_annotations -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_diff_annotations() {
        use std::{hint::black_box, time::Instant};

        let mut old = String::new();
        let mut new = String::new();
        for i in 0..10_000 {
            old.push_str(&format!("line {i} unchanged content\n"));
            if i % 10 == 5 {
                new.push_str(&format!("line {i} MODIFIED content\n"));
            } else {
                new.push_str(&format!("line {i} unchanged content\n"));
            }
        }
        let font = Font {
            family: "monospace".into(),
            size: px(14.0),
            line_height: px(20.0),
        };

        // annotation_laid_out cascade benchmark: N=10,000 rows, A=500 annotations.
        let a_count = 500usize;
        let annotations: Vec<DiffAnnotation> = (0..a_count)
            .map(|i| DiffAnnotation {
                id: format!("ann-{i}").into(),
                side: DiffSide::New,
                line: (i * 20) as u32,
                ..Default::default()
            })
            .collect();

        // Simulate old cascade: each layout calls full place() + wakes all A annotations doing linear position() scan.
        let mut old_st = State::new(font.clone(), px(8.0));
        old_st.set_texts(&old, &new, false);
        layout_state(&mut old_st);
        old_st.annotations = annotations.clone();
        old_st.place();
        let t2 = Instant::now();
        for a in &annotations {
            old_st.annotation_heights.insert(a.id.clone(), px(48.0));
            old_st.place();
            for other in &annotations {
                let idx = old_st.annotations.iter().position(|x| x.id == other.id);
                let top = idx.and_then(|i| {
                    let (row, off) = old_st.placed.get(i).copied().flatten()?;
                    Some(old_st.geometry.top(row) + old_st.geometry.text_height(row) + off)
                });
                black_box(top);
            }
        }
        let old_ann_dt = t2.elapsed();

        // New: each layout does O(log N) incremental update, then coalesced single geo bump reads all A tops in O(log N).
        let mut new_st = State::new(font, px(8.0));
        new_st.set_texts(&old, &new, false);
        layout_state(&mut new_st);
        new_st.annotations = annotations.clone();
        new_st.place();
        let t3 = Instant::now();
        for a in &annotations {
            new_st.update_annotation_height(&a.id, px(48.0));
        }
        for other in &annotations {
            black_box(new_st.annotation_top(&other.id));
        }
        let new_ann_dt = t3.elapsed();
        println!(
            "diff annotation_laid_out (N={}, A={a_count}): old_cascade={old_ann_dt:?}, incremental_coalesced={new_ann_dt:?}, speedup={:.1}x",
            new_st.rows.len(),
            old_ann_dt.as_secs_f64() / new_ann_dt.as_secs_f64().max(1e-12)
        );
    }

    #[test]
    fn single_hunk_matches_hunks() {
        let mut old = String::new();
        let mut new = String::new();
        for i in 0..80 {
            old.push_str(&format!("old line {i}\n"));
            if i % 10 == 3 {
                new.push_str(&format!("changed line {i}\n"));
            } else {
                new.push_str(&format!("old line {i}\n"));
            }
        }
        let font = Font {
            family: "monospace".into(),
            size: px(14.0),
            line_height: px(20.0),
        };
        let mut st = State::new(font, px(8.0));
        st.set_texts(&old, &new, false);
        let all = st.hunks();
        for (i, expected) in all.iter().enumerate() {
            assert_eq!(st.hunk(i), Some(*expected));
        }
        assert_eq!(st.hunk(all.len()), None);
    }

    /// Run with `cargo test --release -p nsh-base --lib diff::controller::tests::bench_diff_hunk_actions -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_diff_hunk_actions() {
        use std::{hint::black_box, time::Instant};

        let mut old = String::new();
        let mut new = String::new();
        for i in 0..10_000 {
            old.push_str(&format!("line {i} unchanged content\n"));
            if i % 10 == 5 {
                new.push_str(&format!("line {i} MODIFIED content\n"));
            } else {
                new.push_str(&format!("line {i} unchanged content\n"));
            }
        }
        let font = Font {
            family: "monospace".into(),
            size: px(14.0),
            line_height: px(20.0),
        };
        let mut st = State::new(font, px(8.0));
        st.set_texts(&old, &new, false);
        let h_count = st.model.hunks.len();

        let t0 = Instant::now();
        for frame in 0..200 {
            let hunks = st.hunks();
            let base = (frame * 3) % h_count;
            for k in 0..3 {
                black_box(hunks.get((base + k) % h_count).copied());
            }
        }
        let old_dt = t0.elapsed();

        let t1 = Instant::now();
        for frame in 0..200 {
            let base = (frame * 3) % h_count;
            for k in 0..3 {
                black_box(st.hunk((base + k) % h_count));
            }
        }
        let new_dt = t1.elapsed();
        println!(
            "diff hunk_actions (H={h_count}, 200 scrolls): full_hunks={old_dt:?}, single_hunk={new_dt:?}, speedup={:.1}x",
            old_dt.as_secs_f64() / new_dt.as_secs_f64().max(1e-12)
        );
    }
}
