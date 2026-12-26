//! The diff view's controller: the two texts, their model and rows, the
//! revisions bindings subscribe to, and what props and the ref do to them.

use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    ops::Range,
    rc::Rc,
    sync::Arc,
};

use nsh_core::{
    element::Style,
    prelude::*,
    selection::{DocumentLine, SelectionDocument},
};
use ropey::Rope;
use rustc_hash::FxHashMap;

use super::{
    DiffAnnotation, DiffChange, DiffDecoration, DiffExpand, DiffFile, DiffHunk, DiffInline,
    DiffLayout, DiffLineRange, DiffRevealOptions, DiffSide, DiffStats, DiffViewEvent,
    DiffViewProps, DiffVisibleLines, DiffVisibleRange,
    files::{self, Files, Joined, Segment},
    geometry::{self, Geometry},
    layout::{self, Expansions, Layout, Options, Row},
    model::{self, DiffModel, InlineMode},
    review::Target,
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
    text_view::merge_styles,
};

/// Columns a tab takes.
const TAB: usize = 4;

/// One side's text: its lines, their highlighting, and how they are
/// numbered.
pub(crate) struct Side {
    pub(crate) text: Arc<str>,
    /// The text as a rope, made the first time a line of it is highlighted
    /// (a patch's sides are highlighted by their segments, so they never make one).
    rope: std::cell::OnceCell<Rope>,
    /// The start of every line.
    starts: Vec<usize>,
    pub(crate) highlighter: Option<Highlighter>,
    /// The widest line, in columns (tabs expanded).
    pub(crate) columns: usize,
    /// A patch's numbering: `(first line in the text, its number in the
    /// file)` of each hunk, in order. Empty: line `i` is number `i + 1`.
    numbers: Vec<(usize, usize)>,
    /// A patch's hunks' lines, each hunk highlighted on its own (`files.rs`);
    /// empty: `highlighter` highlights the whole text.
    pub(crate) segments: Vec<Segment>,
    /// The app's decorations on this side, a piece per line
    /// ([`resolve_decorations`]), by line.
    decorations: Vec<Piece>,
}

impl Side {
    fn new(text: String, numbers: Vec<(usize, usize)>) -> Side {
        let mut side = Side {
            rope: std::cell::OnceCell::new(),
            text: Arc::from(""),
            starts: Vec::new(),
            highlighter: None,
            columns: 0,
            numbers,
            segments: Vec::new(),
            decorations: Vec::new(),
        };
        side.replace_text(&text);
        side
    }

    fn replace_text(&mut self, text: &str) {
        if &*self.text == text {
            return;
        }
        if let Some(highlighter) = &mut self.highlighter {
            if self.rope.get().is_none() {
                let _ = self.rope.set(Rope::from_str(&self.text));
            }
            if let Some(rope) = self.rope.get_mut() {
                super::highlight::edit(highlighter, rope, &self.text, text);
            }
        } else {
            self.rope = std::cell::OnceCell::new();
        }
        self.text = text.into();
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

    /// The pieces of the app's decorations on `line`, outer ones first.
    fn decorations(&self, line: usize) -> &[Piece] {
        let line = line as u32;
        let from = self.decorations.partition_point(|p| p.line < line);
        let to = from + self.decorations[from..].partition_point(|p| p.line == line);
        &self.decorations[from..to]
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
    /// The app's decorations' look of the row (`lineClass`, `lineStyle`).
    pub(crate) line: Look,
}

/// Classes and an inline style the app's decorations give a span or a
/// row, those of inner decorations after those of outer ones.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Look {
    pub(crate) class: Option<SharedString>,
    pub(crate) style: Option<Style>,
}

impl Look {
    /// The classes and styles of `items` in order, the later winning.
    fn of<'a>(
        items: impl Iterator<Item = (Option<&'a SharedString>, Option<&'a Style>)> + Clone,
    ) -> Look {
        let mut classes = items.clone().filter_map(|(class, _)| class);
        let class = match (classes.next(), classes.next()) {
            (None, _) => None,
            (Some(one), None) => Some(one.clone()),
            (Some(first), Some(second)) => {
                let mut joined = format!("{first} {second}");
                for class in classes {
                    joined.push(' ');
                    joined.push_str(class);
                }
                Some(joined.into())
            }
        };
        let styles = items.filter_map(|(_, style)| style);
        let style = styles
            .clone()
            .next()
            .is_some()
            .then(|| merge_styles(styles));
        Look { class, style }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.class.is_none() && self.style.is_none()
    }
}

/// A decoration of the app on one line of a side: bytes `start..end` of
/// the line (empty: the line's look only), and the decoration's index in
/// `decorations`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Piece {
    line: u32,
    start: u32,
    end: u32,
    item: u32,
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

/// A run of a line's text with one token, whether it changed within the
/// line, and the look the app's decorations give it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Span {
    pub(crate) text: String,
    pub(crate) token: Option<Token>,
    pub(crate) changed: bool,
    pub(crate) look: Look,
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
    /// The code each column of `rows` shows, for selections: made when a
    /// column first asks after the rows changed ([`State::document`]).
    documents: [Option<SelectionDocument>; 3],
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
    /// The annotations' heights as they laid out, by id. Only the ones
    /// that showed have one; the others take [`State::annotation_estimate`].
    pub(crate) annotation_heights: HashMap<SharedString, Points>,
    /// The annotations made so far (the first time the rows made reached
    /// their line): they stay made while their line is in the diff, so
    /// what the app keeps in one (a comment being written, a fold) is not
    /// lost when the view scrolls away.
    pub(crate) shown: HashSet<SharedString>,
    /// The cards whose wrapper reported no height while the view aimed at a
    /// target and had a height above zero kept: the app lays a card out
    /// empty before its content comes. The aim's end takes them as they are.
    held_empty: HashSet<SharedString>,
    /// The first row whose height changed in the last `place_reported`
    /// (the one that moves rows below it): the caller takes it.
    pub(crate) moved_from: Option<usize>,
    /// The heights measured at another width than the view has now (it
    /// changed since): they place their own annotation's row, but leave the
    /// mean that estimates the others until the annotation measures again.
    heights_stale: HashSet<SharedString>,
    /// The annotations that reported a height since the rows were placed:
    /// one `place_reported` takes them all.
    reported: Vec<SharedString>,
    /// How many times all the rows were placed.
    #[cfg(test)]
    places: u32,
    /// A patch's files (none for two texts).
    pub(crate) files: Files,
    /// Lines that differ only in whitespace are unchanged (`ignoreWhitespace`).
    pub(crate) ignore_whitespace: bool,
    /// Each change's last row takes a row below it for the app's hunk
    /// actions (a terminal's: placed over the rows, they would cover code).
    pub(crate) action_rows: bool,
    /// The app's decorations (`decorations`), as it gave them.
    decoration_items: Vec<DiffDecoration>,
    /// The built-in highlighting's tokens color the text (`highlighting`).
    pub(crate) highlighting: bool,
}

impl State {
    fn new(font: Font, column: Points) -> State {
        State {
            old: Side::new(String::new(), Vec::new()),
            new: Side::new(String::new(), Vec::new()),
            model: DiffModel::compute("", ""),
            rows: Vec::new(),
            documents: Default::default(),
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
            heights_stale: HashSet::new(),
            shown: HashSet::new(),
            held_empty: HashSet::new(),
            moved_from: None,
            reported: Vec::new(),
            #[cfg(test)]
            places: 0,
            files: Files::default(),
            ignore_whitespace: false,
            action_rows: false,
            decoration_items: Vec::new(),
            highlighting: true,
        }
    }

    /// Updates the texts and model when either text or the comparison changes.
    fn set_texts(&mut self, old: &str, new: &str, ignore_whitespace: bool) -> bool {
        if !self.patch
            && self.ignore_whitespace == ignore_whitespace
            && &*self.old.text == old
            && &*self.new.text == new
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
        self.resolve_decorations();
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
            // The segments highlight the side now. A rope kept from the texts
            // would stay unused: `replace_text` keeps it when the text is the same.
            side.rope = std::cell::OnceCell::new();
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
        self.resolve_decorations();
    }

    /// Sets the app's decorations: whether any changed.
    fn set_decorations(&mut self, items: Vec<DiffDecoration>) -> bool {
        if self.decoration_items == items {
            return false;
        }
        self.decoration_items = items;
        self.resolve_decorations();
        true
    }

    /// Finds the app's decorations in the texts again (new texts, new
    /// decorations).
    fn resolve_decorations(&mut self) {
        let items = &self.decoration_items;
        for (which, side) in [
            (DiffSide::Old, &mut self.old),
            (DiffSide::New, &mut self.new),
        ] {
            side.decorations = if items.is_empty() {
                Vec::new()
            } else {
                resolve_decorations(items, which, side, &self.files)
            };
        }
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
        self.documents = Default::default();
        self.rows = if self.files.any() {
            let headers =
                self.files.count() > 1 || props.render_file_header.get_untracked().is_some();
            self.files
                .rows(&self.old.text, &self.new.text, options.layout, headers)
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
        self.reported.clear();
        #[cfg(test)]
        {
            self.places += 1;
        }
        let estimate = if self.annotations.is_empty() {
            Points::ZERO
        } else {
            self.annotation_estimate()
        };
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
                    .unwrap_or(estimate);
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

    /// The top of annotation `id`, `None` while it does not show (O(log N)).
    pub(crate) fn annotation_top(&self, id: &SharedString) -> Option<Points> {
        let &index = self.annotation_index.get(id)?;
        let (row, offset) = self.placed.get(index).copied().flatten()?;
        Some(self.geometry.top(row) + self.geometry.text_height(row) + offset)
    }

    /// The lines each side shows in rows `rows`, as runs of consecutive
    /// lines (a patch's counted in their files).
    pub(crate) fn visible_lines(&self, rows: Range<usize>) -> DiffVisibleRange {
        let mut out = DiffVisibleRange::default();
        let end = rows.end.min(self.rows.len());
        for row in &self.rows[rows.start.min(end)..end] {
            for (which, side, runs) in [
                (DiffSide::Old, &self.old, &mut out.old),
                (DiffSide::New, &self.new, &mut out.new),
            ] {
                let Some(at) = line_at(row, which) else {
                    continue;
                };
                let (path, line) = match self.files.file_of(which, at) {
                    Some(file) => (
                        self.files.path(file),
                        side.number(at).saturating_sub(1) as u32,
                    ),
                    None => (None, at as u32),
                };
                match runs.last_mut() {
                    Some(run) if run.path.as_deref() == path && run.end + 1 == line => {
                        run.end = line;
                    }
                    _ => runs.push(DiffVisibleLines {
                        path: path.map(|p| SharedString::from(p.to_string())),
                        start: line,
                        end: line,
                    }),
                }
            }
        }
        out
    }

    /// The line of `which`'s text that the app's line `line` of that side
    /// is (`revealLine`'s, a decoration's): with a patch, line `line` of
    /// the file at `path`, `None` without a path or where the patch does
    /// not show that line; with two texts the line itself (`path` is not
    /// read). `None` past the side's last line.
    pub(crate) fn text_line(
        &self,
        which: DiffSide,
        path: Option<&str>,
        line: usize,
    ) -> Option<usize> {
        let side = match which {
            DiffSide::Old => &self.old,
            DiffSide::New => &self.new,
        };
        if !self.files.any() {
            return (line < side.lines()).then_some(line);
        }
        let path = path?;
        let (_, lines) = self
            .files
            .lines(which, side.lines())
            .find(|(p, _)| *p == path)?;
        file_runs(side, lines).find_map(|(at, first, count)| {
            (first..first + count)
                .contains(&line)
                .then(|| at + (line - first))
        })
    }

    /// Expands the unchanged lines collapsed around line `line` of
    /// `which`'s text from the separator's nearer end (the first gap's
    /// from below, the last's from above, as their separators expand),
    /// until the line shows with `context` lines past it toward the
    /// separator. Lays nothing out: the caller does.
    pub(crate) fn expand_to(&mut self, which: DiffSide, line: usize, context: usize) {
        let lines = |h: &model::Hunk| match which {
            DiffSide::Old => h.old.clone(),
            DiffSide::New => h.new.clone(),
        };
        let hunks = &self.model.hunks;
        let gap = hunks.partition_point(|h| lines(h).end <= line);
        if hunks.get(gap).is_some_and(|h| lines(h).start <= line) {
            // A change's lines always show.
            return;
        }
        let from = gap.checked_sub(1).map_or(0, |g| lines(&hunks[g]).end);
        let to = hunks.get(gap).map_or(
            match which {
                DiffSide::Old => self.model.old_lines,
                DiffSide::New => self.model.new_lines,
            },
            |h| lines(h).start,
        );
        let (first, last) = (gap == 0, gap == hunks.len());
        // Lines of the gap above the line and below it.
        let above = line.saturating_sub(from);
        let below = to.saturating_sub(line + 1);
        let up = !last && (first || below < above);
        // What each end shows without expanding: its context lines.
        let shown = |edge_of_file: bool| if edge_of_file { 0 } else { context };
        if up {
            let want = (below + 1 + context).saturating_sub(shown(last));
            self.expansions.show(gap, true, want);
        } else {
            let want = (above + 1 + context).saturating_sub(shown(first));
            self.expansions.show(gap, false, want);
        }
    }

    /// The height an annotation that has not shown yet takes: the mean of
    /// those that did at the view's width, so the rows below it are about
    /// where they will be once it shows (none showed: nothing; none at this
    /// width yet: the mean of the others).
    fn annotation_estimate(&self) -> Points {
        // A card that laid out empty (the app renders its content after
        // the commit that places it) says nothing of how tall they are.
        //
        // Of the annotations there are: the height of one the app took away
        // stays (it is as tall when it comes back) and is no estimate.
        let heights = || {
            self.annotations
                .iter()
                .filter_map(|a| Some((&a.id, *self.annotation_heights.get(&a.id)?)))
                .filter(|(_, height)| *height > Points::ZERO)
        };
        let mut count = 0;
        let mut sum = Points::ZERO;
        for (id, height) in heights() {
            if !self.heights_stale.contains(id) {
                count += 1;
                sum += height;
            }
        }
        if count == 0 {
            for (_, height) in heights() {
                count += 1;
                sum += height;
            }
        }
        match count {
            0 => Points::ZERO,
            count => sum / count as f32,
        }
    }

    /// The view's width changed: what the annotations measured is of
    /// another width, until they measure again.
    pub(crate) fn widths_changed(&mut self) {
        self.heights_stale
            .extend(self.annotation_heights.keys().cloned());
    }

    /// Takes `annotations` as the app's, and forgets the heights of those
    /// that are gone, and that they were made.
    pub(crate) fn set_annotations(&mut self, annotations: Vec<DiffAnnotation>) {
        self.annotations = annotations;
        if self.annotation_heights.is_empty() && self.shown.is_empty() {
            return;
        }
        let ids: HashSet<&SharedString> = self.annotations.iter().map(|a| &a.id).collect();
        self.shown.retain(|id| ids.contains(id));
        self.held_empty.retain(|id| ids.contains(id));
        // The height of an annotation that is gone stays for the one that
        // comes back with its id (a file shown again): its row is placed at
        // once as tall as it was, and moves nothing when it lays out the
        // same. A long run of other annotations lets them go.
        if self.annotation_heights.len() > 1024 + 4 * ids.len() {
            self.annotation_heights.retain(|id, _| ids.contains(id));
            self.heights_stale.retain(|id| ids.contains(id));
        }
    }

    /// Takes the height annotation `id` laid out. `true` when it is a new
    /// one and no `place_reported` waits for it yet: the caller has one run
    /// after the layout pass, which brings the heights of every annotation
    /// in it.
    ///
    /// `hold_empty`: the view aims at a target. A wrapper whose content is not
    /// made yet (the app renders it after the commit that placed it) lays
    /// out empty: that is not a height while one above zero is kept for the
    /// card (the estimate counts only heights above zero), and the aim's end
    /// takes it ([`State::empties_released`]).
    pub(crate) fn annotation_height(
        &mut self,
        id: &SharedString,
        height: Points,
        hold_empty: bool,
    ) -> bool {
        let known = self.annotation_heights.get(id).copied();
        if hold_empty && height <= Points::ZERO && known.is_some_and(|h| h > Points::ZERO) {
            self.held_empty.insert(id.clone());
            return false;
        }
        self.held_empty.remove(id);
        let fresh = !self.heights_stale.remove(id);
        if fresh && known.is_some_and(|h| (h - height).abs() < px(0.5)) {
            return false;
        }
        self.annotation_heights.insert(id.clone(), height);
        self.reported.push(id.clone());
        self.reported.len() == 1
    }

    /// The aim at a target ended: the empty wrappers held are the heights of
    /// their cards. `true` when a `place_reported` is due.
    pub(crate) fn empties_released(&mut self) -> bool {
        for id in std::mem::take(&mut self.held_empty) {
            self.annotation_height(&id, Points::ZERO, false);
        }
        !self.reported.is_empty()
    }

    /// The cards are not made any more (`renderAnnotation` went): nothing
    /// of theirs is kept but their heights.
    pub(crate) fn cards_gone(&mut self) {
        self.shown.clear();
        self.held_empty.clear();
    }

    /// Places the rows of the heights reported since the rows were placed,
    /// those of the annotations that did not show too (their estimate
    /// moved), each in O(log N); `false` when none was reported (a
    /// `place` took them already).
    pub(crate) fn place_reported(&mut self) -> bool {
        let reported = std::mem::take(&mut self.reported);
        if reported.is_empty() {
            return false;
        }
        // Duplicate ids across rows fall back to all the rows.
        if self.annotation_index.len() != self.annotations.len() {
            self.place();
            self.moved_from = Some(0);
            return true;
        }
        let mut rows: Vec<usize> = Vec::new();
        for id in &reported {
            if let Some(&index) = self.annotation_index.get(id) {
                rows.extend(self.placed[index].map(|(row, _)| row));
            }
        }
        // The annotations that did not show take the estimate, which moved.
        for (index, annotation) in self.annotations.iter().enumerate() {
            if !self.annotation_heights.contains_key(&annotation.id) {
                rows.extend(self.placed[index].map(|(row, _)| row));
            }
        }
        rows.sort_unstable();
        rows.dedup();
        let estimate = self.annotation_estimate();
        self.moved_from = None;
        for row in rows {
            if self.place_row(row, estimate) {
                self.moved_from = self.moved_from.or(Some(row));
            }
        }
        true
    }

    /// Places the annotations of `row` again and takes the height they
    /// make (`place` for one row). `true` when the row's height changed (a
    /// split row's is the taller side's).
    fn place_row(&mut self, row: usize, estimate: Points) -> bool {
        let (mut old_below, mut new_below) = (Points::ZERO, Points::ZERO);
        for &index in self.row_annotations.get(&row).into_iter().flatten() {
            let annotation = &self.annotations[index];
            let below = if self.split && annotation.side == DiffSide::Old {
                &mut old_below
            } else {
                &mut new_below
            };
            self.placed[index] = Some((row, *below));
            *below += self
                .annotation_heights
                .get(&annotation.id)
                .copied()
                .unwrap_or(estimate);
        }
        let extra = old_below.max(new_below) + self.action_row_extra(row);
        self.geometry.set_extra(row, extra)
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

    /// Every line of code the rows show on one side (the unified code for
    /// `None`), in order, each named by its row: what a selection covers,
    /// as only the rows in view are mounted. Its texts are the ones
    /// [`State::cell`] draws, tabs expanded.
    pub(crate) fn document(&mut self, side: Option<DiffSide>) -> SelectionDocument {
        let slot = side.map_or(2, |side| side as usize);
        if let Some(document) = &self.documents[slot] {
            return document.clone();
        }
        const EXPANDED: u32 = 2;
        let mut expanded = String::new();
        let mut lines = Vec::with_capacity(self.rows.len());
        for (row, content) in self.rows.iter().enumerate() {
            let &Row::Line { old, new, .. } = content else {
                continue;
            };
            let shown = match side {
                Some(DiffSide::Old) => old.map(|line| (0, line)),
                Some(DiffSide::New) => new.map(|line| (1, line)),
                // A context line is the new text's, as in `cell`.
                None => new
                    .map(|line| (1, line))
                    .or_else(|| old.map(|line| (0, line))),
            };
            let Some((source, line)) = shown else {
                continue;
            };
            let from = if source == 0 { &self.old } else { &self.new };
            let key = (line as u32) << 1 | source;
            let (source, start, len) = match expand_tabs(from.line(line)) {
                Cow::Borrowed(text) => (source, from.starts[line], text.len()),
                Cow::Owned(text) => {
                    let start = expanded.len();
                    expanded.push_str(&text);
                    (EXPANDED, start, text.len())
                }
            };
            lines.push(DocumentLine {
                id: row as u32,
                key,
                source,
                start: start as u32,
                end: (start + len) as u32,
            });
        }
        let sources = vec![
            Arc::clone(&self.old.text),
            Arc::clone(&self.new.text),
            expanded.into(),
        ];
        let document = SelectionDocument::new(sources, lines);
        self.documents[slot] = Some(document.clone());
        document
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
        let (items, highlighting) = (&self.decoration_items, self.highlighting);
        Some(match side {
            DiffSide::Old => cell(&self.old, old, old_tint, &changed.0, items, highlighting),
            DiffSide::New => cell(&self.new, new, new_tint, &changed.1, items, highlighting),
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
        weight: FontWeight::NORMAL,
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

/// The cell of `line` of `side`: its tokens (with `highlighting`), its
/// `changed` ranges and the app's decorations `items` on it.
fn cell(
    side: &Side,
    line: Option<usize>,
    tint: Tint,
    changed: &[Range<usize>],
    items: &[DiffDecoration],
    highlighting: bool,
) -> RowCell {
    let Some(line) = line else {
        return RowCell {
            kind: Tint::Filler,
            spans: Vec::new(),
            line: Look::default(),
        };
    };
    let text = side.line(line);
    let tokens = match highlighting {
        true => side.tokens(line),
        false => Vec::new(),
    };
    let decorations = side.decorations(line);
    let look = Look::of(decorations.iter().map(|p| {
        let d = &items[p.item as usize];
        (d.line_class.as_ref(), d.line_style.as_ref())
    }));
    RowCell {
        kind: tint,
        spans: decorated_spans(text, &tokens, changed, decorations, items),
        line: look,
    }
}

/// The pieces of the decorations of `items` on side `which` of `side`: a
/// piece per line each covers, by line, and on a line the outer ones first
/// (starting first, then longer, then given first). With a patch
/// (`files`), a decoration counts in its file's lines (`path`), and only
/// the lines its hunks show have pieces.
fn resolve_decorations(
    items: &[DiffDecoration],
    which: DiffSide,
    side: &Side,
    files: &Files,
) -> Vec<Piece> {
    // Where the lines of each file show, as runs of `(first line in the
    // text, its line in the file from 0, lines)`: a hunk's lines each.
    let mut runs: FxHashMap<&str, Vec<(usize, usize, usize)>> = FxHashMap::default();
    for (path, lines) in files.lines(which, side.lines()) {
        runs.entry(path).or_default().extend(file_runs(side, lines));
    }
    let whole = [(0, 0, side.lines())];
    let bounds = |d: &DiffDecoration| {
        let (a, b) = (d.range.start, d.range.end);
        (a.min(b), a.max(b))
    };
    let mut columns = Columns::default();
    let mut out = Vec::new();
    for (item, d) in items.iter().enumerate() {
        if d.side != which {
            continue;
        }
        let styles_text = d.class.is_some() || d.style.is_some() || d.token.is_some();
        let styles_line = d.line_class.is_some() || d.line_style.is_some();
        if !styles_text && !styles_line {
            continue;
        }
        let shown: &[(usize, usize, usize)] = match files.any() {
            true => match d.path.as_deref().and_then(|path| runs.get(path)) {
                Some(runs) => runs,
                None => continue,
            },
            false => &whole,
        };
        let (start, end) = bounds(d);
        let first = start.line as usize;
        // A range ending at a line's start covers the lines before it.
        let last = match end.column == 0 && end.line > start.line {
            true => end.line as usize - 1,
            false => end.line as usize,
        };
        for &(at, file_first, count) in shown {
            if count == 0 {
                continue;
            }
            let (low, high) = (first.max(file_first), last.min(file_first + count - 1));
            for file_line in low..=high {
                let line = at + (file_line - file_first);
                let from = match file_line == first {
                    true => columns.byte(side, line, start.column),
                    false => 0,
                };
                let to = match file_line == end.line as usize {
                    true => columns.byte(side, line, end.column),
                    false => side.line(line).len(),
                };
                if from >= to && !styles_line {
                    continue;
                }
                out.push(Piece {
                    line: line as u32,
                    start: from as u32,
                    end: to.max(from) as u32,
                    item: item as u32,
                });
            }
        }
    }
    // Clipping to a line can make nested ranges look identical. Keep the
    // sweep in byte order, breaking ties by the original text positions.
    let priority = |p: &Piece| {
        let (start, end) = bounds(&items[p.item as usize]);
        (start, std::cmp::Reverse(end), p.item)
    };
    out.sort_unstable_by(|a, b| {
        (a.line, a.start)
            .cmp(&(b.line, b.start))
            .then_with(|| priority(a).cmp(&priority(b)))
    });
    out
}

/// Where the lines of a patch's file show in `side`'s text, given its
/// `lines` there: runs of `(first line in the text, its line in the file
/// from 0, lines)`, a hunk's lines each.
fn file_runs(side: &Side, lines: Range<usize>) -> impl Iterator<Item = (usize, usize, usize)> + '_ {
    let numbers = &side.numbers;
    let from = numbers.partition_point(|(first, _)| *first < lines.start);
    let to = numbers.partition_point(|(first, _)| *first < lines.end);
    (from..to).filter_map(move |k| {
        let (first, number) = numbers[k];
        let next = numbers
            .get(k + 1)
            .map_or(lines.end, |(f, _)| (*f).min(lines.end));
        (next > first).then(|| (first, number.saturating_sub(1), next - first))
    })
}

/// The bytes of UTF-16 columns of a side's lines, for the line asked last
/// (a highlighter's decorations come line by line, several to a line).
#[derive(Default)]
struct Columns {
    line: Option<usize>,
    ascii: bool,
    /// The byte of each UTF-16 unit of a line that is not ASCII.
    units: Vec<u32>,
}

impl Columns {
    /// The byte of UTF-16 column `column` of line `line` of `side`: the
    /// line's end past it, a character's start inside its surrogate pair.
    fn byte(&mut self, side: &Side, line: usize, column: u32) -> usize {
        let text = side.line(line);
        if self.line != Some(line) {
            self.line = Some(line);
            self.ascii = text.is_ascii();
            self.units.clear();
            if !self.ascii {
                for (at, c) in text.char_indices() {
                    self.units
                        .extend(std::iter::repeat_n(at as u32, c.len_utf16()));
                }
            }
        }
        match self.ascii {
            true => (column as usize).min(text.len()),
            false => self
                .units
                .get(column as usize)
                .map_or(text.len(), |at| *at as usize),
        }
    }
}

/// `text` cut where its tokens or its changed ranges begin or end, tabs
/// expanded.
#[cfg(test)]
pub(crate) fn spans(
    text: &str,
    tokens: &[(Range<usize>, Token)],
    changed: &[Range<usize>],
) -> Vec<Span> {
    decorated_spans(text, tokens, changed, &[], &[])
}

/// `text` cut where its tokens, its changed ranges or the app's
/// decorations on it (`decorations`, pieces of `items`) begin or end, tabs
/// expanded. A decoration's `token` takes the place of the tokens under
/// it; the innermost decoration's wins.
pub(crate) fn decorated_spans(
    text: &str,
    tokens: &[(Range<usize>, Token)],
    changed: &[Range<usize>],
    decorations: &[Piece],
    items: &[DiffDecoration],
) -> Vec<Span> {
    if decorations.is_empty() {
        // Both sources give sorted, non-overlapping ranges. Merge their
        // boundaries, advancing each range only when it runs out.
        let mut token_cuts = tokens.iter().flat_map(|(r, _)| [r.start, r.end]).peekable();
        let mut change_cuts = changed.iter().flat_map(|r| [r.start, r.end]).peekable();
        let cuts = std::iter::from_fn(|| match (token_cuts.peek(), change_cuts.peek()) {
            (Some(a), Some(b)) if a <= b => token_cuts.next(),
            (_, Some(_)) => change_cuts.next(),
            _ => token_cuts.next(),
        });
        return cut(text, tokens, changed, cuts, &[], items);
    }
    // Decorations nest and overlap: their boundaries are sorted with the
    // others'.
    let mut cuts: Vec<usize> = tokens
        .iter()
        .flat_map(|(r, _)| [r.start, r.end])
        .chain(changed.iter().flat_map(|r| [r.start, r.end]))
        .chain(
            decorations
                .iter()
                .flat_map(|p| [p.start as usize, p.end as usize]),
        )
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    cut(text, tokens, changed, cuts.into_iter(), decorations, items)
}

/// `text` cut at `cuts` (ascending), its spans' tokens, changes and
/// decorations' looks found as [`decorated_spans`] says.
fn cut(
    text: &str,
    tokens: &[(Range<usize>, Token)],
    changed: &[Range<usize>],
    cuts: impl Iterator<Item = usize>,
    decorations: &[Piece],
    items: &[DiffDecoration],
) -> Vec<Span> {
    let (mut tokens, mut changed) = (tokens, changed);
    // The decorations over the run: those begun by its start and not yet
    // ended, in `decorations`' order (by start, outer ones first). Every
    // decoration's ends are cuts, so one begun and not ended covers the
    // whole run. Pieces join as runs reach their starts, so a run costs
    // the decorations over it, not all of the line's.
    let (mut ahead, mut open): (&[Piece], Vec<&Piece>) = (decorations, Vec::new());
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
        while let Some((p, rest)) = ahead.split_first()
            && p.start as usize <= start
        {
            open.push(p);
            ahead = rest;
        }
        open.retain(|p| end <= p.end as usize);
        let over = open.iter().map(|p| &items[p.item as usize]);
        let token = over
            .clone()
            .filter_map(|d| d.token)
            .next_back()
            .map(|t| t.syntax())
            .or(token);
        let look = match decorations.is_empty() {
            true => Look::default(),
            false => Look::of(over.map(|d| (d.class.as_ref(), d.style.as_ref()))),
        };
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
            Some(last)
                if last.token == token && last.changed == is_changed && last.look == look =>
            {
                last.text.push_str(&piece)
            }
            _ => out.push(Span {
                text: piece,
                token,
                changed: is_changed,
                look,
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
    /// Counts the times the aim waited for the rows to be quiet: the wait
    /// that ends it is the last one's.
    pub(crate) aim_quiet: Rc<Cell<u64>>,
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
    /// A line of a side's text (`revealLine`), and where it goes.
    Line(DiffSide, usize, ScrollAlignment),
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
            selection: signal(None),
            line_drag: Rc::default(),
            anchor: Rc::default(),
            hover: signal(None),
            hover_keys: Rc::default(),
            hscroll: [element_ref(), element_ref()],
            hscroll_x: Rc::default(),
            nav: Rc::default(),
            aim_quiet: Rc::default(),
            rows_window: Default::default(),
            pending_jump: Rc::default(),
        };
        // Before the texts: with the built-in highlighting off they are
        // never parsed.
        dv.st.borrow_mut().highlighting = props.highlighting.get_untracked();
        dv.follow_props();
        dv.report_scroll();
        dv.report_hunk_bounds();
        dv.report_visible_range();
        dv
    }

    fn bump(&self) {
        // From the effects that follow the props too, once they are done.
        untracked(|| self.rev.update(|r| *r += 1));
    }

    /// The highlighting changed: the rows in view read it again.
    fn bump_highlighting(&self) {
        untracked(|| self.hl_rev.update(|r| *r += 1));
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
        // The first run always lays the rows out, so the layout effect below
        // can skip its own first run.
        let first = std::cell::Cell::new(true);
        effect(move || {
            let old = dv.props.old_value.get();
            let new = dv.props.new_value.get();
            let patch_text = dv.props.patch.get();
            let language = dv.props.language.get();
            let ignore_whitespace = dv.props.ignore_whitespace.get();
            let first_run = first.replace(false);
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
                if model_changed || first_run {
                    st.relayout(&dv.props);
                }
                (model_changed, syntax_changed)
            };
            if model_changed || first_run {
                dv.bump();
            }
            if model_changed {
                untracked(|| dv.texts_changed());
            } else if syntax_changed {
                dv.bump_highlighting();
            }
            if model_changed || dv.reported.get().is_none() {
                dv.report_stats();
            }
            if model_changed || syntax_changed {
                dv.load_syntaxes();
            }
        });
        let dv = self.clone();
        // The patch effect above laid the rows out with these props on its
        // first run.
        let first = std::cell::Cell::new(true);
        effect(move || {
            dv.props.layout.get();
            dv.props.context_lines.get();
            dv.props.expand_all.get();
            dv.props.soft_wrap.get();
            dv.props.render_file_header.get();
            if first.replace(false) {
                return;
            }
            dv.st.borrow_mut().relayout(&dv.props);
            dv.bump();
        });
        let dv = self.clone();
        effect(move || {
            let decorations = dv.props.decorations.get();
            if dv.st.borrow_mut().set_decorations(decorations) {
                dv.bump_highlighting();
            }
        });
        let dv = self.clone();
        effect(move || {
            let highlighting = dv.props.highlighting.get();
            let changed = {
                let mut st = dv.st.borrow_mut();
                let changed = st.highlighting != highlighting;
                st.highlighting = highlighting;
                changed
            };
            if changed {
                dv.bump_highlighting();
                untracked(|| dv.load_syntaxes());
            }
        });
        let dv = self.clone();
        effect(move || {
            let annotations = dv.props.annotations.get();
            // No card before and none now: nothing moves the rows.
            let idle = annotations.is_empty() && dv.st.borrow().annotations.is_empty();
            // Cards that go, or that take the mean of the others, move the
            // rows: the one at the top of the view stays there.
            let top_row = if idle {
                None
            } else {
                untracked(|| dv.top_row())
            };
            {
                let mut st = dv.st.borrow_mut();
                st.set_annotations(annotations);
                st.place();
            }
            dv.bump();
            if idle {
                return;
            }
            untracked(|| {
                dv.rows_moved(top_row);
                // The list changed while the aim runs: the 500 ms start again,
                // whether the view was told to scroll or not.
                dv.aim_waits_for_quiet();
            });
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
        self.scroll_to_target(Target::Hunk(index), animated);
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
                old_value: st.old.text.to_string(),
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
                new_value: st.new.text.to_string(),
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

    pub(crate) fn reveal_line(&self, side: DiffSide, line: usize, options: DiffRevealOptions) {
        let path = options.path.as_deref();
        let (at, patch) = {
            let st = self.st.borrow();
            (st.text_line(side, path, line), st.files.any())
        };
        let Some(at) = at else {
            let side = match side {
                DiffSide::Old => "old",
                DiffSide::New => "new",
            };
            match (patch, path) {
                (true, None) => log::warn!("DiffView.revealLine: a patch's line needs a `path`"),
                (true, Some(path)) => log::warn!(
                    "DiffView.revealLine: line {line} of the {side} side of `{path}` is not in the diff"
                ),
                (false, _) => {
                    log::warn!("DiffView.revealLine: line {line} of the {side} side out of range")
                }
            }
            return;
        };
        if self.st.borrow().row_of(side, at).is_none() {
            match path.filter(|_| patch) {
                // A patch shows all of its files' lines but a collapsed file's.
                Some(path) => self.set_file_collapsed(path, Some(false)),
                None => {
                    {
                        let mut st = self.st.borrow_mut();
                        let context = self.props.context_lines.get_untracked() as usize;
                        st.expand_to(side, at, context);
                        st.relayout(&self.props);
                    }
                    self.bump();
                    self.schedule_highlight();
                }
            }
        }
        if self.wait_for_layout(Jump::Line(side, at, options.vertical)) {
            return;
        }
        self.scroll_to_line(side, at, options.vertical, options.animated);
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
        let index = self.st.borrow().files.index(path);
        if let Some(index) = index {
            self.scroll_to_target(Target::File(index), animated);
        }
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
                Jump::Line(side, line, vertical) => dv.scroll_to_line(side, line, vertical, false),
                _ => {}
            }
        });
    }

    // Highlighting.

    fn load_syntaxes(&self) {
        let st = self.st.borrow();
        // Off, the texts are not parsed: the app's decorations color them.
        if !st.highlighting || !st.highlighted() {
            return;
        }
        drop(st);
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
        if !self.st.borrow().highlighting || self.highlighting.replace(true) {
            return;
        }
        let dv = self.clone();
        self.spawn(async move {
            loop {
                if !dv.st.borrow().highlighting {
                    break;
                }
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
                            let rope = side.rope.get_or_init(|| Rope::from_str(&side.text));
                            let guess = (first > h.frontier().saturating_add(GUESS_DISTANCE))
                                .then(|| h.guess(rope, start, start_offset, last))
                                .flatten();
                            let job = h.job(rope, last + LOOKAHEAD, SLICE);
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
                weight: FontWeight::NORMAL,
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
                .highlight(
                    side.rope.get_or_init(|| Rope::from_str(&side.text)),
                    lines,
                    std::time::Duration::MAX,
                )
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
        assert_eq!(
            state
                .new
                .rope
                .get_or_init(|| Rope::from_str(&state.new.text)),
            after
        );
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
            .job(
                state
                    .new
                    .rope
                    .get_or_init(|| Rope::from_str(&state.new.text)),
                10,
                std::time::Duration::MAX,
            )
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

    #[cfg(feature = "highlight")]
    #[test]
    fn a_patch_drops_the_rope_of_a_side_it_highlights_by_segments() {
        // The patch's sides have the texts' lines, so `replace_text` finds
        // the same text and keeps the rope it made for the texts.
        let mut state = rust_diff("old\n", "new\n");
        assert!(state.old.rope.get().is_some());
        assert!(state.new.rope.get().is_some());
        let joined = files::join(
            "--- a/main.rs\n+++ b/main.rs\n@@ -1 +1 @@\n-old\n+new\n",
            Some("rs"),
            false,
        );
        state.set_patch(joined, false);
        assert!(state.old.rope.get().is_none());
        assert!(state.new.rope.get().is_none());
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

    /// A state of `rows` unchanged one-line rows (10 points each) with an
    /// annotation under every `every`-th row.
    fn annotated(rows: usize, every: usize) -> State {
        let font = Font {
            family: "mono".into(),
            size: px(10.0),
            weight: FontWeight::NORMAL,
            line_height: px(10.0),
        };
        let mut st = State::new(font, px(6.0));
        st.rows = (0..rows)
            .map(|line| Row::Line {
                old: Some(line),
                new: Some(line),
                kind: layout::Kind::Context,
                hunk: None,
            })
            .collect();
        st.row_lines = vec![1; rows];
        st.annotations = (0..rows)
            .step_by(every)
            .map(|line| DiffAnnotation {
                id: format!("a{line}").into(),
                side: DiffSide::New,
                line: line as u32,
            })
            .collect();
        st.place();
        st
    }

    #[test]
    fn the_heights_of_a_layout_pass_place_only_the_rows_of_the_annotations() {
        // Forty annotations in 3000 rows.
        let mut st = annotated(3000, 75);
        assert_eq!(st.annotations.len(), 40);
        let before = st.places;
        let ids: Vec<_> = st.annotations.iter().map(|a| a.id.clone()).collect();
        let asks = ids
            .iter()
            .filter(|id| st.annotation_height(id, px(30.0), false))
            .count();
        // The first asks for the one `place_reported` that takes every
        // height, which places no row but the annotations'.
        assert_eq!(asks, 1);
        assert!(st.place_reported());
        assert_eq!(st.places, before);
        assert_eq!(st.geometry.height(), px(30_000.0 + 40.0 * 30.0));
        // Nothing left to place, and the same heights again ask for nothing.
        assert!(!st.place_reported());
        assert!(
            !ids.iter()
                .any(|id| st.annotation_height(id, px(30.0), false))
        );
        // A new height starts the next pass.
        assert!(st.annotation_height(&ids[0], px(40.0), false));
        assert!(!st.annotation_height(&ids[1], px(40.0), false));
    }

    #[test]
    fn an_annotation_that_did_not_show_is_as_tall_as_those_that_did() {
        let mut st = annotated(3000, 75);
        let ids: Vec<_> = st.annotations.iter().map(|a| a.id.clone()).collect();
        // Nothing showed yet: nothing is below the rows.
        assert_eq!(st.geometry.height(), px(30_000.0));
        st.annotation_height(&ids[0], px(20.0), false);
        st.annotation_height(&ids[1], px(40.0), false);
        st.place();
        // The 38 that did not show take the mean, 30, each.
        assert_eq!(st.geometry.height(), px(30_000.0 + 60.0 + 38.0 * 30.0));
        // The row of the first annotation is above all of them: it stays.
        assert_eq!(st.geometry.top(75), px(750.0 + 20.0));
    }

    #[test]
    fn the_estimate_forgets_the_heights_of_annotations_that_are_gone() {
        let mut st = annotated(3000, 75);
        let ids: Vec<_> = st.annotations.iter().map(|a| a.id.clone()).collect();
        st.annotation_height(&ids[0], px(20.0), false);
        st.annotation_height(&ids[1], px(100.0), false);
        assert_eq!(st.annotation_estimate(), px(60.0));
        // The second is resolved: only the first is left to estimate by.
        let kept: Vec<_> = st
            .annotations
            .iter()
            .filter(|a| a.id != ids[1])
            .cloned()
            .collect();
        let all = st.annotations.clone();
        st.set_annotations(kept);
        assert_eq!(st.annotation_estimate(), px(20.0));
        // All gone: nothing to estimate by.
        st.set_annotations(Vec::new());
        assert_eq!(st.annotation_estimate(), Points::ZERO);
        // The ones that come back are as tall as they were: placed at once
        // (a file shown again), and the same height laid out moves nothing.
        st.set_annotations(all);
        st.place();
        assert_eq!(st.annotation_estimate(), px(60.0));
        assert_eq!(
            st.geometry.height(),
            px(30_000.0 + 20.0 + 100.0 + 38.0 * 60.0)
        );
        assert!(!st.annotation_height(&ids[0], px(20.0), false));
        assert!(!st.place_reported());
    }

    #[test]
    fn a_card_that_laid_out_empty_does_not_lower_the_estimate() {
        let mut st = annotated(3000, 75);
        let ids: Vec<_> = st.annotations.iter().map(|a| a.id.clone()).collect();
        st.annotation_height(&ids[0], px(40.0), false);
        // The app renders a card's content after the commit that places it:
        // it laid out empty first.
        st.annotation_height(&ids[1], Points::ZERO, false);
        assert_eq!(st.annotation_estimate(), px(40.0));
        // It places its own row as tall as it is, the 38 cards that did not
        // show take the 40.
        st.place();
        assert_eq!(st.geometry.height(), px(30_000.0 + 40.0 + 38.0 * 40.0));
    }

    #[test]
    fn an_empty_wrapper_does_not_replace_the_height_kept_while_the_view_aims() {
        let mut st = annotated(3000, 75);
        let ids: Vec<_> = st.annotations.iter().map(|a| a.id.clone()).collect();
        st.annotation_height(&ids[0], px(40.0), false);
        st.annotation_height(&ids[1], px(400.0), false);
        st.place();
        // The card comes back with its id (the file is shown again, or the
        // card unfolds): the app lays out its wrapper empty, then its content.
        assert!(!st.annotation_height(&ids[1], Points::ZERO, true));
        assert!(!st.place_reported());
        assert_eq!(st.annotation_heights.get(&ids[1]), Some(&px(400.0)));
        assert_eq!(st.annotation_estimate(), px(220.0));
        // The content lays out as it was: nothing moves, nothing is reported.
        assert!(!st.annotation_height(&ids[1], px(400.0), true));
        assert!(!st.empties_released());
        // A card with no height kept does take the empty wrapper, as before.
        assert!(st.annotation_height(&ids[2], Points::ZERO, true));
        st.place_reported();
        // Without an aim the empty wrapper is the card's height.
        assert!(st.annotation_height(&ids[1], Points::ZERO, false));
    }

    #[test]
    fn a_card_that_stays_empty_is_as_tall_as_it_is_once_the_aim_ended() {
        let mut st = annotated(3000, 75);
        let ids: Vec<_> = st.annotations.iter().map(|a| a.id.clone()).collect();
        st.annotation_height(&ids[1], px(400.0), false);
        st.place();
        assert!(!st.annotation_height(&ids[1], Points::ZERO, true));
        assert_eq!(st.annotation_heights.get(&ids[1]), Some(&px(400.0)));
        // The aim ends with the wrapper still empty: that is its height.
        assert!(st.empties_released());
        assert_eq!(st.annotation_heights.get(&ids[1]), Some(&Points::ZERO));
        assert!(st.place_reported());
        // Nothing is left to release.
        assert!(!st.empties_released());
    }

    #[test]
    fn the_cards_that_go_hold_no_empty_wrapper() {
        let mut st = annotated(3000, 75);
        let ids: Vec<_> = st.annotations.iter().map(|a| a.id.clone()).collect();
        for id in &ids[1..3] {
            st.annotation_height(id, px(400.0), false);
        }
        st.place();
        st.annotation_height(&ids[1], Points::ZERO, true);
        st.annotation_height(&ids[2], Points::ZERO, true);
        // `renderAnnotation` goes off: the cards are not made any more.
        st.cards_gone();
        assert!(!st.empties_released());
        // An annotation that is gone is not held either.
        st.annotation_height(&ids[1], Points::ZERO, true);
        let rest: Vec<_> = st
            .annotations
            .iter()
            .filter(|a| a.id != ids[1])
            .cloned()
            .collect();
        st.set_annotations(rest);
        assert!(!st.empties_released());
    }

    #[test]
    fn a_new_width_starts_the_estimate_again() {
        let mut st = annotated(3000, 75);
        let ids: Vec<_> = st.annotations.iter().map(|a| a.id.clone()).collect();
        st.annotation_height(&ids[0], px(20.0), false);
        st.annotation_height(&ids[1], px(40.0), false);
        st.place();
        st.widths_changed();
        // Until one measures at the new width, the old heights are all
        // there is.
        assert_eq!(st.annotation_estimate(), px(30.0));
        // The same height at the new width is a report: it takes the mean.
        assert!(st.annotation_height(&ids[0], px(20.0), false));
        assert_eq!(st.annotation_estimate(), px(20.0));
        // The old width's height still places its own annotation's row.
        assert!(st.place_reported());
        assert_eq!(
            st.geometry.height(),
            px(30_000.0 + 20.0 + 40.0 + 38.0 * 20.0)
        );
        // Measured again at the new width, it counts.
        st.annotation_height(&ids[1], px(60.0), false);
        assert_eq!(st.annotation_estimate(), px(40.0));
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
                weight: FontWeight::NORMAL,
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
            heights_stale: HashSet::new(),
            shown: HashSet::new(),
            held_empty: HashSet::new(),
            moved_from: None,
            reported: Vec::new(),
            places: 0,
            files: Files::default(),
            ignore_whitespace: false,
            action_rows: false,
            documents: Default::default(),
            decoration_items: Vec::new(),
            highlighting: true,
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
            weight: FontWeight::NORMAL,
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
                assert!(st.annotation_height(&id, height, false));
                assert!(st.place_reported());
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
            weight: FontWeight::NORMAL,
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

        // New: each layout pass takes the heights and places the rows of the annotations once, then reads all A tops.
        let mut new_st = State::new(font, px(8.0));
        new_st.set_texts(&old, &new, false);
        layout_state(&mut new_st);
        new_st.annotations = annotations.clone();
        new_st.place();
        let t3 = Instant::now();
        for a in &annotations {
            new_st.annotation_height(&a.id, px(48.0), false);
        }
        new_st.place_reported();
        for other in &annotations {
            black_box(new_st.annotation_top(&other.id));
        }
        let new_ann_dt = t3.elapsed();
        println!(
            "diff annotation_laid_out (N={}, A={a_count}): old_cascade={old_ann_dt:?}, place_once={new_ann_dt:?}, speedup={:.1}x",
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
            weight: FontWeight::NORMAL,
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
            weight: FontWeight::NORMAL,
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
