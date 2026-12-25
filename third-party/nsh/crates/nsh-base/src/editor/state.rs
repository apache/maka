//! What an editor holds between frames, outside the reactive graph: the
//! buffer, the selections, the display map, the highlighter and the marks.
//! The view reads it in bindings that subscribe to the revisions the
//! component bumps ([`super::Revisions`]), so a change reaches only what
//! depends on it.

use std::{
    hash::{Hash, Hasher},
    ops::Range,
    rc::Rc,
};

use nsh_core::{
    element::FontWeight,
    geometry::{Bounds, Point as Pt, Points, Size, px},
};
use rustc_hash::{FxHashMap, FxHashSet, FxHasher};

use super::{
    EditorBlock, EditorBlockPlacement, EditorDecoration, EditorDiagnostic,
    EditorDiagnosticSeverity, EditorDiagnosticTag, EditorGutterPlacement, EditorPosition,
    EditorSearch, EditorSearchResult, EditorSelection, app_highlight,
    buffer::{Buffer, Change},
    commands::{EditOptions, Editing},
    diagnostics::{self, Mark},
    display::{DisplayMap, FontRun, Label},
    edit_log::EditLog,
    fold::{self, FoldRange},
    fold_set,
    highlight::{Highlighter, LineEdit, Syntax},
    language::LanguageConfig,
    movement, search,
    types::{RowLayout, Selection, Selections},
};
use crate::syntax::Token;

/// How many matches a search counts at most.
pub(crate) const MATCH_LIMIT: usize = 10_000;

/// The font the text is drawn and measured in.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Font {
    pub(crate) family: nsh_core::element::SharedString,
    pub(crate) size: Points,
    pub(crate) weight: FontWeight,
    pub(crate) line_height: Points,
}

impl Font {
    /// The CSS `font` shorthand `measure_text` takes.
    pub(crate) fn css(&self) -> String {
        let families = nsh_core::css_font_families(self.family.as_str());
        let family = if families.is_empty() {
            "system-ui"
        } else {
            &families
        };
        if self.weight == FontWeight::NORMAL {
            format!("{}px {family}", self.size.0)
        } else {
            format!("{} {}px {family}", self.weight.0, self.size.0)
        }
    }
}

/// The measures of a text in another font than the editor's
/// ([`face_font`]).
pub(crate) type MeasureFont = Rc<dyn Fn(&Font) -> Rc<dyn Fn(&str) -> Points>>;

/// The font of a decoration's text (`family`, `size` and / or `weight`
/// set, the editor's `base` otherwise), as drawn: its size grown by the
/// user's text size (`scale`) as the editor's is. A row with larger text
/// is taller in proportion: the editor's row height times the sizes'
/// ratio, in whole points, never less than the editor's.
pub(crate) fn face_font(
    base: &Font,
    scale: f32,
    family: Option<&nsh_core::element::SharedString>,
    size: Option<Points>,
    weight: Option<FontWeight>,
) -> Font {
    let size = size.map_or(base.size, |size| size * scale);
    let line_height = if size > base.size && base.size.0 > 0.0 {
        Points((base.line_height.0 * size.0 / base.size.0).ceil())
    } else {
        base.line_height
    };
    Font {
        family: family.cloned().unwrap_or_else(|| base.family.clone()),
        size,
        weight: weight.unwrap_or(base.weight),
        line_height,
    }
}

/// What a label's laid-out width is kept by: its look (its label,
/// classes and style; 0 without a label) and its font (0: the editor's).
pub(crate) type LabelKey = (u64, u64);

/// A font a decoration sets on a span, as the app gave it (the core grows
/// it by the user's text size, as every text's).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SpanFont {
    pub(crate) family: nsh_core::element::SharedString,
    pub(crate) size: Points,
    pub(crate) weight: FontWeight,
}

/// A decoration's font size when it is one (finite, above zero).
fn valid_size(size: Option<Points>) -> Option<Points> {
    size.filter(|s| s.0.is_finite() && s.0 > 0.0)
}

/// A decoration's font weight when it is one (100–900).
fn valid_weight(weight: Option<FontWeight>) -> Option<FontWeight> {
    weight.filter(|w| (100..=900).contains(&w.0))
}

/// A span of a row's text and what styles it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Span {
    pub(crate) text: String,
    pub(crate) token: Option<Token>,
    /// The font a decoration sets on it; `None`: the editor's.
    pub(crate) font: Option<SpanFont>,
    /// The decorations over it (indexes into the editor's decorations).
    pub(crate) decorations: Vec<usize>,
    /// The diagnostics over it: their tags (faded, struck through) and
    /// the most serious one's underline.
    pub(crate) tags: SpanTags,
    /// A replaced range's label, shown in place of `text` (the range's).
    pub(crate) label: Option<SpanLabel>,
    /// What an input method is composing, not in the text yet.
    pub(crate) composition: bool,
}

/// A replaced range's label in a row: its decoration and its look and
/// font. A row whose label changes look or font is a new row's content,
/// so its box is made again rather than kept with the old label.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SpanLabel {
    /// Its decoration, an index into the editor's decorations.
    pub(crate) item: usize,
    /// Its look and font ([`State::label_key`]).
    pub(crate) key: LabelKey,
}

/// The diagnostics over a span: how its text is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct SpanTags {
    /// The most serious diagnostic's severity: a wavy underline of its
    /// color (a tagged hint shows in its text alone, as language clients
    /// draw it).
    pub(crate) severity: Option<EditorDiagnosticSeverity>,
    /// Under an `unnecessary` diagnostic: faded.
    pub(crate) unnecessary: bool,
    /// Under a `deprecated` diagnostic: struck through.
    pub(crate) deprecated: bool,
}

impl SpanTags {
    /// The tags of `diagnostic`.
    fn of(diagnostic: &EditorDiagnostic) -> SpanTags {
        let quiet =
            diagnostic.severity == EditorDiagnosticSeverity::Hint && !diagnostic.tags.is_empty();
        SpanTags {
            severity: (!quiet).then_some(diagnostic.severity),
            unnecessary: diagnostic.tags.contains(&EditorDiagnosticTag::Unnecessary),
            deprecated: diagnostic.tags.contains(&EditorDiagnosticTag::Deprecated),
        }
    }

    /// Nothing to draw.
    pub(crate) fn is_empty(self) -> bool {
        self.severity.is_none() && !self.unnecessary && !self.deprecated
    }

    /// Both spans' tags.
    fn union(self, other: SpanTags) -> SpanTags {
        let severity = match (self.severity, other.severity) {
            (Some(a), Some(b)) => Some(if diagnostics::rank(b) < diagnostics::rank(a) {
                b
            } else {
                a
            }),
            (a, b) => a.or(b),
        };
        SpanTags {
            severity,
            unnecessary: self.unnecessary || other.unnecessary,
            deprecated: self.deprecated || other.deprecated,
        }
    }
}

/// What one display row shows: its spans, whether a fold ends it (the
/// placeholder after the text) and its line's number when it starts the
/// line.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct RowContent {
    pub(crate) spans: Vec<Span>,
    pub(crate) folded: bool,
    /// Text of the row follows that is not drawn
    /// ([`DRAWN_CHARS`](super::display::DRAWN_CHARS)).
    pub(crate) cut: bool,
    /// The decorations whose line styles cover the row's line.
    pub(crate) line_decorations: Vec<usize>,
    /// The row's height as the app's values are (the core grows it by the
    /// user's text size) when larger text makes it taller than a line.
    pub(crate) line_height: Option<Points>,
}

/// What the gutter shows for a display row.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct GutterRow {
    /// The line number to show (from 1), on a row that starts its line.
    pub(crate) number: Option<usize>,
    /// The line has a caret.
    pub(crate) active: bool,
    /// A fold can start on the line: `Some(folded)`.
    pub(crate) fold: Option<bool>,
    /// The most serious diagnostic on the line.
    pub(crate) severity: Option<EditorDiagnosticSeverity>,
}

/// Where a decoration's gutter mark is on a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum GutterPlace {
    /// Beside the whole row: a line the range covers.
    Row,
    /// Across the row's top: an empty range at its line's start.
    Top,
    /// Across the row's bottom: an empty range further in its line.
    Bottom,
}

/// A decoration's gutter mark on a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GutterMark {
    /// The decoration (its index in the editor's decorations).
    pub(crate) item: usize,
    pub(crate) place: GutterPlace,
}

/// A decoration's mark on the overview ruler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RulerMark {
    /// The decoration (its index in the editor's decorations).
    pub(crate) item: usize,
    /// The display rows it covers.
    pub(crate) rows: Range<usize>,
}

/// A rectangle to draw, in the coordinates of the rows' box.
pub(crate) type Rect = Bounds<Points>;

/// A block of the app's in view: the block as the app gave it, and its
/// place in the rows' box.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ShownBlock {
    pub(crate) block: EditorBlock,
    pub(crate) top: Points,
    pub(crate) height: Points,
}

/// What an input method is composing and where it shows: in the primary
/// caret's display row, at the caret, before the commit puts it in the
/// text.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Composing {
    /// The composed text, tabs as spaces.
    pub(crate) text: String,
    /// Where it goes in (the primary caret).
    pub(crate) at: usize,
    /// The display row it shows in.
    pub(crate) row: usize,
    /// Its width in the font its commit will take (the decoration font
    /// around the caret, else the editor's).
    pub(crate) width: Points,
}

impl Composing {
    /// `rect`, drawn over bytes `span` of display row `row`, where it shows
    /// while this composes: what follows the caret moves aside by the
    /// composed text's width, what spans the caret widens by as much.
    pub(crate) fn shift(&self, row: usize, span: Range<usize>, mut rect: Rect) -> Rect {
        if row != self.row {
            return rect;
        }
        if span.start >= self.at {
            rect.origin.x += self.width;
        } else if span.end > self.at {
            rect.size.width += self.width;
        }
        rect
    }
}

/// The editor's state.
pub(crate) struct State {
    pub(crate) buffer: Buffer,
    pub(crate) selections: Selections,
    pub(crate) display: DisplayMap,
    pub(crate) highlighter: Option<Highlighter>,
    /// What highlights the language: the built-in highlighter, or the
    /// app's (`register_highlighter`).
    pub(crate) syntax: Syntax,
    pub(crate) language: &'static LanguageConfig,
    pub(crate) options: EditOptions,
    pub(crate) font: Font,
    /// How much the user's text size grows the app's font sizes
    /// (`fontScale`; 1 in a terminal).
    pub(crate) font_scale: f32,
    /// The measures of the decorations' fonts.
    measure_font: MeasureFont,
    /// A decoration sets a font.
    has_fonts: bool,
    pub(crate) diagnostics: Vec<Mark<EditorDiagnostic>>,
    /// Which diagnostics are long: a row looks for the short ones over it
    /// by start, through the long ones one by one.
    tag_reach: app_highlight::Reach,
    /// The decorations' ranges, each carrying its index in `decoration_items`.
    pub(crate) decorations: Vec<Mark<usize>>,
    /// The decorations as the app gave them (classes and styles by index).
    pub(crate) decoration_items: Vec<EditorDecoration>,
    /// Which decorations are long: a row looks for the short ones over it
    /// by start, through the long ones one by one, not among all.
    decoration_reach: app_highlight::Reach,
    /// The decorations with a `label` (replacing decorations), carried
    /// through edits as `decorations` are, each with its index in
    /// `decoration_items`.
    labeled: Vec<Mark<usize>>,
    /// Which labeled decorations are long.
    label_reach: app_highlight::Reach,
    /// Each decoration's label look (its label, classes and style) as a
    /// key of `label_widths`; 0 without a label.
    pub(crate) label_keys: Vec<u64>,
    /// The width each labeled decoration's own box was laid out at, by
    /// its index in `decoration_items`, with the look and font it was laid
    /// out in.
    laid_labels: FxHashMap<usize, (LabelKey, f32)>,
    /// What a label whose box has not been laid out yet is taken to be,
    /// by look and font: the width the first box of that look and font
    /// reported. Never changed by later reports, so boxes of one look that
    /// disagree (each in its own context) cannot keep laying the rows out
    /// again: each keeps its own width in `laid_labels`.
    label_widths: FxHashMap<LabelKey, f32>,
    /// The labeled decorations a selection touches (indexes into
    /// `labeled`), as last shown.
    touched: Vec<usize>,
    /// The labels shown are worked out again at the next
    /// [`Self::sync_labels`]: the text, the decorations or a width changed.
    labels_dirty: bool,
    /// The editor has the focus: only then does a selection bring a
    /// replaced range's text back.
    focused: bool,
    /// The app's blocks as it gave them (the first of an id), by the index
    /// the display map's blocks carry.
    pub(crate) block_items: Vec<EditorBlock>,
    /// The built-in highlighting on (`highlighting`).
    pub(crate) highlighting: bool,
    pub(crate) search: Option<EditorSearch>,
    pub(crate) matches: Vec<Range<usize>>,
    pub(crate) search_error: Option<String>,
    pub(crate) compiled: search::Compiled,
    /// Where folds can start, found again after edits (lazily).
    fold_candidates: Option<Vec<FoldRange>>,
    /// Folding on.
    pub(crate) folding: bool,
    /// The app's `foldRanges` (normalized, carried through edits); None:
    /// folds by indentation.
    app_folds: Option<Vec<FoldRange>>,
    /// Every folded range, nested ones included (sorted, normalized).
    folded: Vec<FoldRange>,
    /// The folded ranges last reported (`onFoldChange`).
    pub(crate) reported_folds: Vec<FoldRange>,
    /// What an input method is composing at the primary caret.
    pub(crate) composition: Option<String>,
    /// The text last reported to the app (`onChange`) or set by it, and
    /// the buffer's version then: an unchanged version is an unchanged
    /// text, with no need to make or compare the whole text.
    pub(crate) reported: Option<(u64, nsh_core::element::SharedString)>,
    /// The edits made since (`onChange`'s `edits`).
    pub(crate) edit_log: EditLog,
    /// The texts reported before `reported` that the app has not passed
    /// back as `value` yet, oldest first: `onChange` round trips through
    /// the app, so a busy app passes back a text the user has typed past.
    /// Such a `value` is an echo, not an edit (taking it would undo the
    /// newer keystrokes and type them again where the caret went).
    /// Kept as `(length, hash)` of each text, so a long burst costs no
    /// copies of the document.
    pub(crate) unechoed: std::collections::VecDeque<(usize, u64)>,
    /// The app has passed a reported text back as `value` (it is
    /// controlled): until then, `unechoed` matches only its oldest pending
    /// report (`front`), so a non-echoing app can still set an earlier
    /// text.
    pub(crate) echoes: bool,
    /// `reported` is a text `onChange` reported (not the app's `value`)
    /// that the app has not passed back yet.
    pub(crate) reported_pending: bool,
    /// The selections last reported (`onSelectionChange`).
    pub(crate) reported_selections: Vec<EditorSelection>,
    /// What a search in the selection searches, carried through edits
    /// (`select::set_search`).
    pub(crate) search_scope: Option<Vec<Mark<()>>>,
}

impl State {
    pub(crate) fn new(
        text: &str,
        language: &'static LanguageConfig,
        options: EditOptions,
        font: Font,
        measure: Rc<dyn Fn(&str) -> Points>,
    ) -> State {
        let buffer = Buffer::new(text);
        // Until the view gives the platform's measures: the editor's,
        // scaled by size.
        let base_size = font.size.0.max(1.0);
        let base = measure.clone();
        let measure_font: MeasureFont = Rc::new(move |font: &Font| {
            let base = base.clone();
            let ratio = font.size.0 / base_size;
            Rc::new(move |text: &str| base(text) * ratio)
        });
        let mut display = DisplayMap::new(measure, options.tab_size);
        display.set_line_height(font.line_height);
        display.rebuild(&buffer);
        let edit_log = EditLog::new(&buffer);
        State {
            buffer,
            selections: Selections::default(),
            display,
            // Made here where it needs nothing loaded first (its first job
            // loads the syntaxes); on the web once they come from the page
            // (`Ed::load_syntaxes`).
            highlighter: if Highlighter::ready() {
                Highlighter::new(language.syntax_hint)
            } else {
                None
            },
            syntax: Syntax::builtin(language.syntax_hint),
            language,
            options,
            font,
            font_scale: 1.0,
            measure_font,
            has_fonts: false,
            diagnostics: Vec::new(),
            tag_reach: app_highlight::Reach::default(),
            decorations: Vec::new(),
            decoration_items: Vec::new(),
            decoration_reach: app_highlight::Reach::default(),
            labeled: Vec::new(),
            label_reach: app_highlight::Reach::default(),
            label_keys: Vec::new(),
            laid_labels: FxHashMap::default(),
            label_widths: FxHashMap::default(),
            touched: Vec::new(),
            labels_dirty: false,
            focused: false,
            block_items: Vec::new(),
            highlighting: true,
            search: None,
            matches: Vec::new(),
            search_error: None,
            compiled: search::Compiled::default(),
            fold_candidates: None,
            folding: true,
            app_folds: None,
            folded: Vec::new(),
            reported_folds: Vec::new(),
            composition: None,
            reported: None,
            edit_log,
            unechoed: std::collections::VecDeque::new(),
            echoes: false,
            reported_pending: false,
            reported_selections: Vec::new(),
            search_scope: None,
        }
    }

    pub(crate) fn line_height(&self) -> Points {
        self.font.line_height
    }

    /// How text in another font is measured (the platform's text engine).
    pub(crate) fn set_measure_font(&mut self, measure: MeasureFont) {
        self.measure_font = measure;
    }

    /// The fonts the decorations set and the stretches of text in them:
    /// at each byte, the innermost decoration's family, size and weight
    /// (the latest starting; of those the shortest; of equal ranges the
    /// last), each falling back to the editor's. None in a terminal, whose
    /// text is in its Cells.
    fn font_runs(&self) -> (Vec<Font>, Vec<FontRun>) {
        let mut fonts: Vec<Font> = Vec::new();
        let mut runs: Vec<FontRun> = Vec::new();
        if !self.has_fonts || self.display.cells() {
            return (fonts, runs);
        }
        let items = &self.decoration_items;
        let marks: Vec<&Mark<usize>> = self
            .decorations
            .iter()
            .filter(|m| !m.range.is_empty())
            .filter(|m| {
                items.get(m.item).is_some_and(|d| {
                    d.font_family.is_some()
                        || valid_size(d.font_size).is_some()
                        || valid_weight(d.font_weight).is_some()
                })
            })
            .collect();
        let mut cuts: Vec<usize> = marks
            .iter()
            .flat_map(|m| [m.range.start, m.range.end])
            .collect();
        cuts.sort_unstable();
        cuts.dedup();
        // The marks over the stretch between two cuts (by start, so in
        // the order `marks` has them): they cover it whole.
        let mut active: Vec<usize> = Vec::new();
        let mut next = 0;
        for pair in cuts.windows(2) {
            let (start, end) = (pair[0], pair[1]);
            while next < marks.len() && marks[next].range.start <= start {
                active.push(next);
                next += 1;
            }
            active.retain(|&i| marks[i].range.end > start);
            if active.is_empty() {
                continue;
            }
            let innermost = |set: &dyn Fn(&EditorDecoration) -> bool| {
                active
                    .iter()
                    .filter(|&&i| set(&items[marks[i].item]))
                    .max_by_key(|&&i| {
                        let r = &marks[i].range;
                        (r.start, std::cmp::Reverse(r.end), i)
                    })
                    .map(|&i| &items[marks[i].item])
            };
            let family =
                innermost(&|d| d.font_family.is_some()).and_then(|d| d.font_family.as_ref());
            let size = innermost(&|d| valid_size(d.font_size).is_some())
                .and_then(|d| valid_size(d.font_size));
            let weight = innermost(&|d| valid_weight(d.font_weight).is_some())
                .and_then(|d| valid_weight(d.font_weight));
            let font = face_font(&self.font, self.font_scale, family, size, weight);
            if font == self.font {
                continue;
            }
            let face = match fonts.iter().position(|f| *f == font) {
                Some(face) => face,
                None => {
                    fonts.push(font);
                    fonts.len() - 1
                }
            };
            match runs.last_mut() {
                Some(last) if last.range.end == start && last.face == face => last.range.end = end,
                _ => runs.push(FontRun {
                    range: start..end,
                    face,
                }),
            }
        }
        (fonts, runs)
    }

    /// The decorations' fonts after the decorations or the editor's font
    /// changed: the lines whose fonts changed are laid out again. Returns
    /// whether the layout changed.
    fn update_fonts(&mut self) -> bool {
        let (fonts, runs) = self.font_runs();
        let measure = self.measure_font.clone();
        self.display
            .set_fonts(&self.buffer, fonts, runs, |font| measure(font))
    }

    /// The decorations' fonts found again before everything is laid out
    /// again (a new text, font or text size).
    fn carry_fonts(&mut self) {
        let (fonts, runs) = self.font_runs();
        let measure = self.measure_font.clone();
        self.display.carry_fonts(fonts, runs, |font| measure(font));
    }

    /// Runs `f` on an [`Editing`] of the state with `page_rows` rows a page.
    pub(crate) fn editing<R>(
        &mut self,
        page_rows: usize,
        f: impl FnOnce(&mut Editing<'_>) -> R,
    ) -> R {
        let before = self.buffer.snapshot();
        let layout = self.display.layout(&before);
        let mut editing = Editing {
            buffer: &mut self.buffer,
            selections: &mut self.selections,
            language: self.language,
            options: &self.options,
            layout: &layout,
            page_rows,
        };
        f(&mut editing)
    }

    /// Brings what follows the text up to date after `changes` (the
    /// buffer's last change list): the layout, the highlighting, the marks
    /// and the matches.
    pub(crate) fn changed(&mut self, changes: &[Change]) {
        if changes.is_empty() {
            return;
        }
        self.edit_log.push(changes);
        self.decoration_reach.adjust(&mut self.decorations, changes);
        // The fonts' runs move with the text as the decorations do; the
        // lines the edit touched are laid out again with them.
        if self.has_fonts {
            self.display.carry_runs(changes);
        }
        // The blocks keep to their lines before the lines are laid out again.
        if self.display.has_blocks() {
            self.display.carry_blocks(&self.buffer, changes);
        }
        // The labels move with their text before the lines are laid out
        // again; which show is worked out once the selections are known.
        if !self.labeled.is_empty() || !self.display.replaced().is_empty() {
            self.label_reach.adjust(&mut self.labeled, changes);
            self.display.adjust_replaced(changes);
            self.labels_dirty = true;
        }
        match self.buffer.last_line_span() {
            Some(span) => {
                self.display.edited(&self.buffer, span, changes);
                if let Some(h) = &mut self.highlighter {
                    let edit = match changes {
                        [change] => {
                            let line_start = self.buffer.line_start(span.first);
                            let last = span.first + span.new_count - 1;
                            let end = change.range.start + change.new_len;
                            let tail = end - self.buffer.line_start(last);
                            let rest = self.buffer.line_len(last).saturating_sub(tail);
                            let start = change.range.start - line_start;
                            Some(LineEdit {
                                start,
                                tail,
                                rest,
                                old_len: (span.old_count == 1)
                                    .then(|| start + change.range.len() + rest),
                            })
                        }
                        _ => None,
                    };
                    h.edited(&self.buffer, span, changes, edit);
                }
                self.folds_edited(span.first, span.old_count, span.new_count);
            }
            None => {
                self.relayout();
                if let Some(h) = &mut self.highlighter {
                    h.reset(&self.buffer);
                }
            }
        }
        self.tag_reach.adjust(&mut self.diagnostics, changes);
        if let Some(scope) = &mut self.search_scope {
            diagnostics::adjust(scope, usize::MAX, changes);
        }
        self.fold_candidates = None;
        self.find();
        let len = self.buffer.len();
        self.selections.clamp(len);
        self.sync_labels();
    }

    /// Lays everything out again (a new text, font or tab size). The
    /// highlighting stays: it follows the text, not its layout.
    pub(crate) fn relayout(&mut self) {
        // The folds past the text's lines (a new text) go.
        let lines = self.buffer.line_count();
        if self.folded.iter().any(|f| f.end >= lines) {
            self.folded = fold_set::normalize(std::mem::take(&mut self.folded), lines);
            self.display.set_folds(fold_set::outermost(&self.folded));
        }
        if let Some(ranges) = &mut self.app_folds {
            *ranges = fold_set::normalize(std::mem::take(ranges), lines);
        }
        self.display.set_line_height(self.font.line_height);
        if self.has_fonts {
            self.carry_fonts();
        }
        self.display.rebuild(&self.buffer);
        // Labels not measured yet take the new font's widths (their lines
        // laid out again over the new rows), until a box of their look
        // reports again.
        self.label_widths.clear();
        self.labels_dirty = true;
        self.sync_labels();
        self.fold_candidates = None;
    }

    /// The language and what highlights it (`syntax`: the built-in
    /// highlighter's, or the app's for the language).
    pub(crate) fn set_language(&mut self, language: &'static LanguageConfig, syntax: Syntax) {
        if std::ptr::eq(self.language, language) && self.syntax.same(&syntax) {
            return;
        }
        self.language = language;
        self.syntax = syntax;
        self.highlighter = (self.highlighting && self.syntax.ready())
            .then(|| Highlighter::with(&self.syntax))
            .flatten();
        if let Some(h) = &mut self.highlighter {
            h.reset(&self.buffer);
        }
    }

    // Search.

    fn search_scope_ranges(&self) -> Option<Vec<Range<usize>>> {
        self.search_scope
            .as_ref()
            .map(|scope| scope.iter().map(|m| m.range.clone()).collect())
    }

    /// Finds the search's matches again: within the selection scope when
    /// `in_selection` is active (so the limit applies inside it), else over
    /// the whole buffer (only on changed lines after an edit when no match can
    /// hold a line break, `search::find_all`).
    pub(crate) fn find(&mut self) {
        self.matches.clear();
        self.search_error = None;
        let Some(search) = &self.search else { return };
        if search.query.is_empty() {
            return;
        }
        let scope = self.search_scope_ranges();
        match search::find_all(
            &self.buffer,
            search,
            &mut self.compiled,
            scope.as_deref(),
            MATCH_LIMIT,
        ) {
            Ok(found) => self.matches.extend_from_slice(found),
            Err(error) => self.search_error = Some(error),
        }
    }

    /// Every match replace all changes: the matches found, or, when the
    /// limit cut the search off, all of them in the search scope (or the
    /// buffer) found again without the limit.
    pub(crate) fn matches_to_replace(&mut self) -> Vec<Range<usize>> {
        let Some(search) = &self.search else {
            return Vec::new();
        };
        if search.query.is_empty() || self.search_error.is_some() {
            return Vec::new();
        }
        if self.compiled.complete() {
            return self.matches.clone();
        }
        let scope = self.search_scope_ranges();
        let mut compiled = search::Compiled::default();
        let Ok(found) = search::find_all(
            &self.buffer,
            search,
            &mut compiled,
            scope.as_deref(),
            usize::MAX,
        ) else {
            return Vec::new();
        };
        found.to_vec()
    }

    /// The match the primary selection is on. The matches are sorted and
    /// do not overlap, so this is a binary search.
    pub(crate) fn current_match(&self) -> Option<usize> {
        let primary = self.selections.primary().range();
        self.matches
            .binary_search_by(|m| (m.start, m.end).cmp(&(primary.start, primary.end)))
            .ok()
    }

    pub(crate) fn search_result(&self) -> EditorSearchResult {
        EditorSearchResult {
            count: self.matches.len() as u32,
            current: self.current_match().map(|i| i as u32),
            error: self.search_error.clone().map(Into::into),
        }
    }

    // Folds.
    //
    // `folded` is every fold the user folded, nested ones included (as VS
    // Code keeps them): folding a block keeps the folds inside it, so
    // unfolding it shows them folded still. The display map hides the
    // outermost ones.

    /// Where folds can start: the app's `foldRanges` when it gives them,
    /// else the indentation's. Used for whole-file fold operations
    /// (`foldAll`, `foldLevel`); per-line gutter checks and local fold
    /// commands use [`Self::can_fold_at`], [`Self::fold_at`], and
    /// [`Self::fold_for`] without scanning the whole file.
    pub(crate) fn fold_candidates(&mut self) -> &[FoldRange] {
        if !self.folding {
            return &[];
        }
        if let Some(ranges) = &self.app_folds {
            return ranges;
        }
        if self.fold_candidates.is_none() {
            let ranges = fold::fold_ranges(&self.buffer, self.options.tab_size);
            self.fold_candidates = Some(ranges);
        }
        self.fold_candidates.as_deref().unwrap_or_default()
    }

    /// Whether a fold can start on `line` (O(1) local indentation lookahead
    /// when using indentation folding; binary search when using `foldRanges`).
    pub(crate) fn can_fold_at(&self, line: usize) -> bool {
        if !self.folding {
            return false;
        }
        match &self.app_folds {
            Some(ranges) => ranges.binary_search_by_key(&line, |f| f.start).is_ok(),
            None => fold::can_fold(&self.buffer, line, self.options.tab_size),
        }
    }

    /// The fold that can start on `line`.
    #[cfg(test)]
    pub(crate) fn fold_at(&self, line: usize) -> Option<FoldRange> {
        if !self.folding {
            return None;
        }
        match &self.app_folds {
            Some(ranges) => ranges
                .binary_search_by_key(&line, |f| f.start)
                .ok()
                .map(|i| ranges[i]),
            None => fold::fold_starting_at(&self.buffer, line, self.options.tab_size),
        }
    }

    /// The fold starting on `line`, else the innermost fold containing `line`.
    fn fold_for(&self, line: usize) -> Option<FoldRange> {
        if !self.folding {
            return None;
        }
        match &self.app_folds {
            Some(ranges) => fold_set::fold_for(ranges, line),
            None => fold::fold_for(&self.buffer, line, self.options.tab_size),
        }
    }

    /// The app's fold ranges (`foldRanges`; None: by indentation).
    pub(crate) fn set_app_folds(&mut self, ranges: Option<Vec<FoldRange>>) {
        let lines = self.buffer.line_count();
        self.app_folds = ranges.map(|ranges| fold_set::normalize(ranges, lines));
        self.fold_candidates = None;
    }

    /// The folded ranges, nested ones included (sorted).
    pub(crate) fn folded(&self) -> &[FoldRange] {
        &self.folded
    }

    /// Folds (`Some(true)`), unfolds (`Some(false)`) or toggles (`None`)
    /// the fold starting on `line`; folding a line no fold starts on folds
    /// the innermost one it is in. Carets inside a new fold move to its
    /// first line's end.
    pub(crate) fn set_fold(&mut self, line: usize, fold: Option<bool>) -> bool {
        let existing = self.folded.iter().position(|f| f.start == line);
        match (existing, fold.unwrap_or(existing.is_none())) {
            (Some(i), false) => {
                self.folded.remove(i);
                self.sync_folds();
                true
            }
            (None, false) => self.unfold_hiding(line),
            (None, true) => {
                let Some(range) = self.fold_for(line) else {
                    return false;
                };
                self.add_folds(vec![range])
            }
            (Some(_), true) => false,
        }
    }

    /// Folds the fold on `line` (as [`Self::set_fold`] finds it) and every
    /// fold inside it.
    pub(crate) fn fold_recursive(&mut self, line: usize) -> bool {
        if !self.folding {
            return false;
        }
        let ranges = match &self.app_folds {
            Some(candidates) => {
                let Some(outer) = fold_set::fold_for(candidates, line) else {
                    return false;
                };
                fold_set::within(candidates, outer).copied().collect()
            }
            None => {
                let Some(outer) = fold::fold_for(&self.buffer, line, self.options.tab_size) else {
                    return false;
                };
                fold::fold_ranges_in(&self.buffer, outer.start..=outer.end, self.options.tab_size)
            }
        };
        self.add_folds(ranges)
    }

    /// Unfolds the fold on `line` (a folded one starting there, else the
    /// one [`Self::set_fold`] would fold) and every fold inside it.
    pub(crate) fn unfold_recursive(&mut self, line: usize) -> bool {
        let folded = self.folded.iter().find(|f| f.start == line).copied();
        let outer = match folded {
            Some(f) => Some(f),
            None => self.fold_for(line),
        };
        let Some(outer) = outer else {
            return self.unfold_hiding(line);
        };
        let before = self.folded.len();
        self.folded
            .retain(|f| f.start < outer.start || f.end > outer.end);
        let changed = self.folded.len() != before;
        if changed {
            self.sync_folds();
        }
        changed
    }

    /// Folds every fold at nesting level `level` (1: those inside no
    /// other), leaving the others as they are.
    pub(crate) fn fold_level(&mut self, level: usize) -> bool {
        let candidates = self.fold_candidates();
        let ranges = candidates
            .iter()
            .zip(fold_set::levels(candidates))
            .filter(|(_, l)| *l == level)
            .map(|(f, _)| *f)
            .collect();
        self.add_folds(ranges)
    }

    /// Folds lines `start + 1..=end` under line `start`, whether a fold
    /// can start there or not (a fold of the selection's lines).
    pub(crate) fn fold_lines(&mut self, start: usize, end: usize) -> bool {
        self.add_folds(vec![FoldRange { start, end }])
    }

    /// Folds the lines of every selection that spans several (a selection
    /// ending at a line's start leaves that line out).
    pub(crate) fn fold_selections(&mut self) -> bool {
        let ranges = self
            .selections
            .all()
            .iter()
            .filter_map(|s| {
                let start = self.buffer.line_of(s.start());
                let mut end = self.buffer.line_of(s.end());
                if end > start && self.buffer.line_start(end) == s.end() {
                    end -= 1;
                }
                (end > start).then_some(FoldRange { start, end })
            })
            .collect();
        self.add_folds(ranges)
    }

    /// Folds every fold that can start (`true`), nested ones too, or
    /// unfolds everything.
    pub(crate) fn fold_all(&mut self, fold: bool) -> bool {
        if fold {
            let ranges = self.fold_candidates().to_vec();
            self.add_folds(ranges)
        } else if self.folded.is_empty() {
            false
        } else {
            self.folded.clear();
            self.sync_folds();
            true
        }
    }

    /// Replaces the folded ranges with `ranges` (the app's `setFolds`), any
    /// lines, not only where folds can start.
    pub(crate) fn set_folds(&mut self, ranges: Vec<FoldRange>) -> bool {
        if !self.folding {
            return false;
        }
        let folds = fold_set::normalize(ranges, self.buffer.line_count());
        if folds == self.folded {
            return false;
        }
        self.folded = folds;
        self.sync_folds();
        self.move_carets_out_of_folds();
        true
    }

    /// Unfolds everything and forgets the folds (`folding` turned off).
    pub(crate) fn clear_folds(&mut self) {
        self.folded.clear();
        self.display.set_folds(Vec::new());
        self.fold_candidates = None;
    }

    /// Unfolds what hides `offset` (a caret moved there, a search match).
    pub(crate) fn reveal(&mut self, offset: usize) -> bool {
        let line = self.buffer.line_of(offset);
        self.display.is_hidden(line) && self.unfold_hiding(line)
    }

    /// Unfolds every fold hiding `line`, nested ones included.
    fn unfold_hiding(&mut self, line: usize) -> bool {
        let before = self.folded.len();
        self.folded.retain(|f| !(line > f.start && line <= f.end));
        let changed = self.folded.len() != before;
        if changed {
            self.sync_folds();
        }
        changed
    }

    /// Adds `ranges` to the folded ones; those crossing a folded range's
    /// end (or one another's) are dropped. Carets they hide move to the end
    /// of their fold's first line. Whether anything was folded.
    fn add_folds(&mut self, ranges: Vec<FoldRange>) -> bool {
        if !self.folding || ranges.is_empty() {
            return false;
        }
        let crosses = |a: &FoldRange, b: &FoldRange| {
            (a.start < b.start && b.start <= a.end && a.end < b.end)
                || (b.start < a.start && a.start <= b.end && b.end < a.end)
        };
        let mut folds = self.folded.clone();
        folds.extend(
            ranges
                .into_iter()
                .filter(|range| !self.folded.iter().any(|f| crosses(f, range))),
        );
        let folds = fold_set::normalize(folds, self.buffer.line_count());
        if folds == self.folded {
            return false;
        }
        self.folded = folds;
        self.sync_folds();
        self.move_carets_out_of_folds();
        true
    }

    /// The display map hides the outermost folded ranges.
    fn sync_folds(&mut self) {
        self.display.set_folds(fold_set::outermost(&self.folded));
        self.display.rebuild(&self.buffer);
    }

    /// Selections with an end in a hidden line become a caret at the end
    /// of the fold's first line.
    fn move_carets_out_of_folds(&mut self) {
        let buffer = &self.buffer;
        let display = &self.display;
        let hidden = |offset: usize| display.hiding_fold(buffer.line_of(offset));
        self.selections
            .map(|s| match hidden(s.head).or_else(|| hidden(s.anchor)) {
                Some(fold) => Selection::caret(buffer.line_end(fold.start)),
                None => s,
            });
    }

    /// The folds and the app's ranges after an edit of lines `first..first
    /// + old_count` (now `first..first + new_count`), the display map's
    /// folds already carried ([`DisplayMap::edited`]).
    fn folds_edited(&mut self, first: usize, old_count: usize, new_count: usize) {
        if let Some(ranges) = &mut self.app_folds {
            *ranges = ranges
                .iter()
                .filter_map(|r| fold_set::carry(*r, first, old_count, new_count))
                .collect();
            let lines = self.buffer.line_count();
            *ranges = fold_set::normalize(std::mem::take(ranges), lines);
        }
        if self.folded.is_empty() {
            return;
        }
        self.folded = fold_set::edited(&self.folded, first, old_count, new_count);
        // A fold the edit unfolded may have held folds the edit kept: they
        // hide now.
        if fold_set::outermost(&self.folded) != self.display.folds() {
            self.sync_folds();
        }
    }

    // Positions.

    pub(crate) fn position(&self, offset: usize) -> EditorPosition {
        self.buffer.position(offset)
    }

    pub(crate) fn offset_of(&self, position: EditorPosition) -> usize {
        self.buffer.offset_of(position)
    }

    pub(crate) fn editor_selections(&self) -> Vec<EditorSelection> {
        self.selections
            .all()
            .iter()
            .map(|s| EditorSelection::new(self.position(s.anchor), self.position(s.head)))
            .collect()
    }

    pub(crate) fn set_editor_selections(&mut self, selections: &[EditorSelection]) {
        let all: Vec<Selection> = selections
            .iter()
            .map(|s| Selection::new(self.offset_of(s.anchor), self.offset_of(s.head)))
            .collect();
        let primary = all.len().saturating_sub(1);
        self.selections = Selections::new(all, primary);
        self.buffer.break_undo_group();
    }

    /// The offset at `point` of the rows' box (a press).
    pub(crate) fn offset_at(&self, point: Pt<Points>) -> usize {
        let row = self.display.row_at_y(point.y);
        let before = self.buffer.snapshot();
        let layout = self.display.layout(&before);
        // The layout's x counts a continuation row's indent itself.
        layout.offset_at(row, point.x.max(px(0.0)))
    }

    /// Where `offset` is drawn: its row's top left and its x.
    pub(crate) fn caret_point(&self, offset: usize) -> Pt<Points> {
        let before = self.buffer.snapshot();
        let layout = self.display.layout(&before);
        // The x counts a continuation row's indent.
        let (row, x) = layout.locate(offset);
        Pt::new(x, self.display.row_top(row))
    }

    /// Where `offset` is drawn ([`Self::caret_point`]) and its row's
    /// height: the caret's box.
    pub(crate) fn caret_box(&self, offset: usize) -> (Pt<Points>, Points) {
        let before = self.buffer.snapshot();
        let layout = self.display.layout(&before);
        let (row, x) = layout.locate(offset);
        (
            Pt::new(x, self.display.row_top(row)),
            self.display.row_height(row),
        )
    }

    /// Where `line` is at the top of the viewport: the top of its first
    /// row's text in the rows' box, past the blocks above it (a line a fold
    /// hides: the fold's first row; past the last line: the last).
    pub(crate) fn top_line_y(&self, line: usize) -> Points {
        let line = line.min(self.buffer.line_count().saturating_sub(1));
        self.display.row_top(self.display.line_row(line))
    }

    /// How tall a page is in rows of a line's height: the viewport's
    /// height less a line kept for context. A page moves by that height,
    /// taller rows and blocks counted.
    pub(crate) fn page_rows(&self, viewport: Points) -> usize {
        ((viewport.0 / self.line_height().0.max(1.0)) as usize)
            .saturating_sub(1)
            .max(1)
    }

    // What the view draws.

    /// What an input method is composing ([`Composing`]), when it is.
    pub(crate) fn composing(&self) -> Option<Composing> {
        let text = self.composition.as_deref()?;
        let at = self.primary_head();
        let before = self.buffer.snapshot();
        let (row, _) = self.display.layout(&before).locate(at);
        let tab = " ".repeat(self.display.tab_size().max(1) as usize);
        let text = text.replace('\t', &tab);
        let width = self.display.inserted_width(at, &text);
        Some(Composing {
            text,
            at,
            row,
            width,
        })
    }

    /// The content of display row `row`, with what an input method is
    /// composing when it shows there (`composing`, from
    /// [`Self::composing`]).
    pub(crate) fn row_content(&self, row: usize, composing: Option<&Composing>) -> RowContent {
        if row >= self.display.row_count() {
            return RowContent::default();
        }
        let mut info = self.display.row(row).clone();
        let row_text = self.display.row_text(&self.buffer, row);
        // What the row draws: a very long one, its start.
        let cut = row_text.range.end < info.range.end;
        info.range = row_text.range.clone();
        let line_start = self.buffer.line_start(info.line);
        // Boundaries where the style changes, in buffer offsets.
        let mut cuts: Vec<usize> = vec![info.range.start, info.range.end];
        let tokens = self
            .highlighter
            .as_ref()
            .filter(|_| self.highlighting)
            .and_then(|h| h.tokens(info.line))
            .unwrap_or_default();
        let row_tokens = if tokens.is_empty() {
            tokens
        } else {
            let first = tokens.partition_point(|(r, _)| line_start + r.end <= info.range.start);
            let last = tokens[first..]
                .partition_point(|(r, _)| line_start + r.start < info.range.end)
                + first;
            &tokens[first..last]
        };
        for (range, _) in row_tokens {
            cuts.push(line_start + range.start);
            cuts.push(line_start + range.end);
        }
        let decorations: Vec<(usize, Range<usize>)> = app_highlight::near(
            &self.decorations,
            &self.decoration_reach,
            info.range.start,
            info.range.end,
        )
        .filter(|(_, m)| m.range.start < info.range.end && m.range.end > info.range.start)
        .filter(|(_, m)| {
            let d = &self.decoration_items[m.item];
            d.class.is_some() || d.style.is_some() || d.token.is_some()
        })
        .map(|(i, m)| (i, m.range.clone()))
        .collect();
        for (_, r) in &decorations {
            cuts.push(r.start);
            cuts.push(r.end);
        }
        let mut tagged: Vec<(SpanTags, Range<usize>)> = app_highlight::near(
            &self.diagnostics,
            &self.tag_reach,
            info.range.start,
            info.range.end,
        )
        .map(|(_, m)| (SpanTags::of(&m.item), self.marked_range(m.range.clone())))
        .filter(|(tags, r)| {
            !tags.is_empty() && r.start < info.range.end && r.end > info.range.start
        })
        .collect();
        // `marked_range` can expand an empty line-end diagnostic backwards to
        // the start of the preceding grapheme, breaking `near`'s start order.
        if tagged.len() > 1 && !tagged.is_sorted_by_key(|(_, r)| r.start) {
            tagged.sort_unstable_by_key(|(_, r)| r.start);
        }
        for (_, r) in &tagged {
            cuts.push(r.start);
            cuts.push(r.end);
        }
        // The decorations' fonts, as the display map measures them (the
        // app's sizes: the core grows them as it grows the editor's).
        let scale = self.font_scale.max(f32::EPSILON);
        let fonts: Vec<(Range<usize>, SpanFont)> = self
            .display
            .row_fonts(row)
            .into_iter()
            .map(|(r, font)| {
                let font = SpanFont {
                    family: font.family.clone(),
                    size: font.size / scale,
                    weight: font.weight,
                };
                (r, font)
            })
            .collect();
        for (r, _) in &fonts {
            cuts.push(r.start);
            cuts.push(r.end);
        }
        let labels = &row_text.labels;
        for (r, _) in labels {
            cuts.push(r.start);
            cuts.push(r.end);
        }
        // A composition the edit that ended it has not cleared yet is not
        // this text's; one still composing shows at a char's start.
        let mut composed = composing
            .filter(|c| c.row == row && self.composition.is_some())
            .map(|c| {
                self.composed_span(c, &info.range, &decorations, row_tokens, &fonts, line_start)
            });
        if let Some((at, _)) = &composed {
            cuts.push(*at);
        }
        cuts.retain(|c| *c >= info.range.start && *c <= info.range.end);
        cuts.sort_unstable();
        cuts.dedup();
        let mut spans: Vec<Span> = Vec::new();
        let mut inline_labels = labels.iter().filter(|(r, _)| r.is_empty()).peekable();
        let (mut next_token, mut next_deco, mut next_tag, mut next_font, mut next_label) =
            (0, 0, 0, 0, 0);
        let (mut active_decos, mut active_tags): (Vec<usize>, Vec<usize>) =
            (Vec::new(), Vec::new());
        for pair in cuts.windows(2) {
            let (start, end) = (pair[0], pair[1]);
            if start >= end {
                continue;
            }
            // The caret composing is never inside a label (one it touches
            // shows its text), so the composition comes before a label or
            // after it.
            if let Some((_, span)) = composed.take_if(|(at, _)| *at <= start) {
                spans.push(span);
            }
            // Empty-range (inline) labels at `start` appear before the text
            // or replacing label starting there.
            while let Some((r, item)) = inline_labels.next_if(|(r, _)| r.start <= start) {
                let font = self.label_font(r.start);
                let key = self.label_key(*item, font.as_ref());
                spans.push(Span {
                    text: String::new(),
                    token: None,
                    font,
                    decorations: Vec::new(),
                    tags: SpanTags::default(),
                    label: Some(SpanLabel { item: *item, key }),
                    composition: false,
                });
            }
            // A replaced range is one span, its label, whatever styles its
            // text.
            while next_label < labels.len() && labels[next_label].0.end <= start {
                next_label += 1;
            }
            if let Some((r, item)) = labels.get(next_label)
                && r.start <= start
                && end <= r.end
            {
                if start == r.start {
                    let font = self.label_font(r.start);
                    let key = self.label_key(*item, font.as_ref());
                    spans.push(Span {
                        text: self.buffer.slice(r.clone()),
                        token: None,
                        font,
                        decorations: Vec::new(),
                        tags: SpanTags::default(),
                        label: Some(SpanLabel { item: *item, key }),
                        composition: false,
                    });
                }
                continue;
            }
            let display = row_text.display_range(start..end);
            let piece = &row_text.text[display];
            if piece.is_empty() {
                continue;
            }
            active_decos.retain(|&k| decorations[k].1.end >= end);
            while next_deco < decorations.len() && decorations[next_deco].1.start <= start {
                if decorations[next_deco].1.end >= end {
                    active_decos.push(next_deco);
                }
                next_deco += 1;
            }
            active_tags.retain(|&k| tagged[k].1.end >= end);
            while next_tag < tagged.len() && tagged[next_tag].1.start <= start {
                if tagged[next_tag].1.end >= end {
                    active_tags.push(next_tag);
                }
                next_tag += 1;
            }
            while next_token < row_tokens.len()
                && line_start + row_tokens[next_token].0.end <= start
            {
                next_token += 1;
            }
            while next_font < fonts.len() && fonts[next_font].0.end <= start {
                next_font += 1;
            }
            let deco_item = |k: usize| self.decorations[decorations[k].0].item;
            let token = active_decos
                .iter()
                .rev()
                .find_map(|&k| self.decoration_items[deco_item(k)].token)
                .map(|t| t.syntax())
                .or_else(|| {
                    row_tokens
                        .get(next_token)
                        .filter(|(r, _)| line_start + r.start <= start && line_start + r.end >= end)
                        .map(|(_, t)| *t)
                });
            let tags = active_tags
                .iter()
                .fold(SpanTags::default(), |all, &k| all.union(tagged[k].0));
            let font = fonts
                .get(next_font)
                .filter(|(r, _)| r.start <= start && r.end >= end)
                .map(|(_, f)| f);
            match spans.last_mut() {
                Some(last)
                    if last.label.is_none()
                        && !last.composition
                        && last.token == token
                        && last.tags == tags
                        && last.font.as_ref() == font
                        && last.decorations.len() == active_decos.len()
                        && last
                            .decorations
                            .iter()
                            .copied()
                            .eq(active_decos.iter().copied().map(deco_item)) =>
                {
                    last.text.push_str(piece);
                }
                _ => spans.push(Span {
                    text: piece.to_owned(),
                    token,
                    font: font.cloned(),
                    decorations: active_decos.iter().copied().map(deco_item).collect(),
                    tags,
                    label: None,
                    composition: false,
                }),
            }
        }
        spans.extend(composed.map(|(_, span)| span));
        for (r, item) in inline_labels {
            let font = self.label_font(r.start);
            let key = self.label_key(*item, font.as_ref());
            spans.push(Span {
                text: String::new(),
                token: None,
                font,
                decorations: Vec::new(),
                tags: SpanTags::default(),
                label: Some(SpanLabel { item: *item, key }),
                composition: false,
            });
        }
        let folded = info.first
            && self
                .display
                .folds()
                .binary_search_by_key(&info.line, |f| f.start)
                .is_ok()
            && self.row_is_last_of_line(row);
        let line_decorations = app_highlight::near(
            &self.decorations,
            &self.decoration_reach,
            line_start,
            self.buffer.line_end(info.line),
        )
        .map(|(_, m)| m)
        .filter(|m| {
            // A range ending at the next line's start (after this line's
            // break) styles this line only, as its gutter and ruler marks.
            let first = self.buffer.line_of(m.range.start);
            let last = self.last_line_of(&m.range);
            info.line >= first && info.line <= last
        })
        .map(|m| m.item)
        .filter(|i| {
            let d = &self.decoration_items[*i];
            d.line_class.is_some() || d.line_style.is_some()
        })
        .collect();
        let height = self.display.row_height(row);
        RowContent {
            spans,
            folded,
            cut,
            line_decorations,
            line_height: (height != self.line_height()).then(|| height / scale),
        }
    }

    /// What an input method is composing, as a span of the row whose
    /// bytes are `range`, with where it goes in. It is styled as the commit
    /// will be: the edit puts it inside the decorations and tokens around
    /// the caret (`decorations`, `tokens`), not in those that start or end
    /// there (`diagnostics::adjust`). The rest of the row keeps its own
    /// spans, so what follows the caret moves aside as it is.
    fn composed_span(
        &self,
        composing: &Composing,
        range: &Range<usize>,
        decorations: &[(usize, Range<usize>)],
        tokens: &[(Range<usize>, Token)],
        fonts: &[(Range<usize>, SpanFont)],
        line_start: usize,
    ) -> (usize, Span) {
        let at = self.buffer.clip(composing.at.clamp(range.start, range.end));
        let inside = |r: &Range<usize>| r.start < at && at < r.end;
        let over: Vec<(usize, Range<usize>)> = decorations
            .iter()
            .filter(|(_, r)| inside(r))
            .cloned()
            .collect();
        let token = app_highlight::token(&over, &self.decorations, &self.decoration_items, at..at)
            .or_else(|| {
                tokens
                    .iter()
                    .find(|(r, _)| inside(&(line_start + r.start..line_start + r.end)))
                    .map(|(_, t)| *t)
            });
        let font = fonts
            .iter()
            .find(|(r, _)| inside(r))
            .map(|(_, f)| f.clone());
        let span = Span {
            text: composing.text.clone(),
            token,
            font,
            decorations: over
                .iter()
                .map(|(i, _)| self.decorations[*i].item)
                .collect(),
            tags: SpanTags::default(),
            label: None,
            composition: true,
        };
        (at, span)
    }

    /// The diagnostics that can overlap bytes `low..=high`, by start
    /// ([`app_highlight::near`]).
    pub(crate) fn diagnostics_near(
        &self,
        low: usize,
        high: usize,
    ) -> impl Iterator<Item = &Mark<EditorDiagnostic>> {
        app_highlight::near(&self.diagnostics, &self.tag_reach, low, high).map(|(_, mark)| mark)
    }

    /// Sets the diagnostics, resolved.
    pub(crate) fn set_diagnostics(&mut self, marks: Vec<Mark<EditorDiagnostic>>) {
        self.tag_reach = app_highlight::Reach::of(&marks);
        self.diagnostics = marks;
    }

    /// Sets the decorations, resolved (`marks`) and as the app gave them.
    pub(crate) fn set_decorations(
        &mut self,
        marks: Vec<Mark<usize>>,
        items: Vec<EditorDecoration>,
    ) -> bool {
        let had_gutter_marks = self.has_gutter_marks();
        self.decoration_reach = app_highlight::Reach::of(&marks);
        // A labeled decoration the app gives again (its range and look)
        // keeps the width its box was laid out at.
        let laid: FxHashMap<(usize, usize, u64), (LabelKey, f32)> = self
            .labeled
            .iter()
            .filter_map(|m| {
                let width = self.laid_labels.get(&m.item)?;
                let look = *self.label_keys.get(m.item)?;
                Some(((m.range.start, m.range.end, look), *width))
            })
            .collect();
        self.labeled = marks
            .iter()
            .filter(|m| items[m.item].label.is_some())
            .cloned()
            .collect();
        self.label_reach = app_highlight::Reach::of(&self.labeled);
        self.label_keys = items.iter().map(label_key).collect();
        self.laid_labels = if laid.is_empty() {
            FxHashMap::default()
        } else {
            self.labeled
                .iter()
                .filter_map(|m| {
                    let look = self.label_keys[m.item];
                    let width = laid.get(&(m.range.start, m.range.end, look))?;
                    Some((m.item, *width))
                })
                .collect()
        };
        // The widths of looks no decoration has any more go.
        let keys: FxHashSet<u64> = self.label_keys.iter().copied().collect();
        self.label_widths.retain(|key, _| keys.contains(&key.0));
        self.decorations = marks;
        let had_fonts = self.has_fonts;
        self.has_fonts = items.iter().any(|d| {
            d.font_family.is_some()
                || valid_size(d.font_size).is_some()
                || valid_weight(d.font_weight).is_some()
        });
        self.decoration_items = items;
        let fonts_changed = if self.has_fonts || had_fonts {
            self.update_fonts()
        } else {
            false
        };
        // After the fonts: a label is drawn in the font around it.
        self.labels_dirty = true;
        let labels_changed = self.sync_labels();
        let gutter_changed = had_gutter_marks != self.has_gutter_marks();
        fonts_changed || labels_changed || gutter_changed
    }

    /// Sets the app's blocks (`blocks`): the first of each id. Whether
    /// anything changed: the blocks, or the rows' places.
    pub(crate) fn set_blocks(&mut self, items: Vec<EditorBlock>) -> bool {
        let mut ids: FxHashSet<nsh_core::element::SharedString> = FxHashSet::default();
        let items: Vec<EditorBlock> = items
            .into_iter()
            .filter(|b| ids.insert(b.id.clone()))
            .collect();
        let blocks = items.iter().enumerate().map(|(item, b)| {
            let above = b.placement == EditorBlockPlacement::Above;
            (b.line as usize, above, b.height.0, item)
        });
        let placed = self.display.set_blocks(&self.buffer, blocks);
        let changed = items != self.block_items;
        self.block_items = items;
        placed || changed
    }

    /// The blocks beside display rows `rows` (the rows in view): each one
    /// as the app gave it, with its place in the rows' box.
    pub(crate) fn shown_blocks(&self, rows: Range<usize>) -> Vec<ShownBlock> {
        self.display
            .blocks_in(rows)
            .into_iter()
            .filter_map(|placed| {
                let block = self.block_items.get(placed.item)?;
                Some(ShownBlock {
                    block: block.clone(),
                    top: placed.top,
                    height: placed.height,
                })
            })
            .collect()
    }

    // Replacing decorations.
    //
    // A labeled decoration on one line shows its label in place of its
    // text (the display map lays its range out as one unit as wide as the
    // label) until a selection touches it while the editor has the focus:
    // then its text shows, and the caret moves and edits through it as
    // through any text.

    /// The editor took or lost the focus. Whether the rows changed.
    pub(crate) fn set_focused(&mut self, focused: bool) -> bool {
        if self.focused == focused {
            return false;
        }
        self.focused = focused;
        self.sync_labels()
    }

    /// The box of decoration `item`'s label was laid out `width` wide
    /// (`key`: its look and font, [`Self::label_key`]). Whether the rows
    /// changed.
    ///
    /// Each decoration's range takes its own box's width: boxes of one
    /// look can be laid out a little apart (each in its own row's styles),
    /// and a width shared by every box of a look would follow whichever
    /// reported last, laying out every row again for each, without end.
    /// The first box of a look and font also gives the width of those not
    /// laid out yet ([`Self::label_width`]), once, so each box changes the
    /// rows at most once for what it reports.
    pub(crate) fn set_label_width(&mut self, item: usize, key: LabelKey, width: f32) -> bool {
        if key.0 == 0 || !width.is_finite() || self.label_keys.get(item) != Some(&key.0) {
            return false;
        }
        let first = !self.label_widths.contains_key(&key);
        if first {
            self.label_widths.insert(key, width);
        }
        let same = self
            .laid_labels
            .insert(item, (key, width))
            .is_some_and(|(k, w)| k == key && (w - width).abs() < 0.01);
        if same && !first {
            return false;
        }
        self.labels_dirty = true;
        self.sync_labels()
    }

    /// Shows the labels of the labeled decorations no selection touches,
    /// after the selections, the text, the decorations, the focus or a
    /// label's width changed. Whether the rows changed. A move that
    /// touches no other label costs a binary search per selection.
    pub(crate) fn sync_labels(&mut self) -> bool {
        if self.labeled.is_empty() && self.display.replaced().is_empty() {
            return false;
        }
        let touched = self.touched_labels();
        if !self.labels_dirty && touched == self.touched {
            return false;
        }
        self.labels_dirty = false;
        let mut shown = Vec::new();
        // The end of the last non-empty range kept: another non-empty range
        // overlapping it is skipped; `last_shown_end` tracks an actively
        // replaced range so empty-range labels strictly inside it are skipped.
        let mut last_end = None;
        let mut last_shown_end = None;
        for (i, m) in self.labeled.iter().enumerate() {
            let range = &m.range;
            if range.is_empty() {
                // Only decorations declared with an empty range act as inline
                // labels; a non-empty replacing decoration collapsed to empty
                // by an edit stays hidden until the app updates decorations.
                let inline = self
                    .decoration_items
                    .get(m.item)
                    .is_some_and(|d| d.range.start == d.range.end);
                if !inline || last_shown_end.is_some_and(|end| range.start < end) {
                    continue;
                }
                shown.push(Mark {
                    range: range.clone(),
                    item: Label {
                        item: m.item,
                        width: self.label_width(m.item, range.start),
                    },
                });
                continue;
            }
            if last_end.is_some_and(|end| range.start < end)
                || self.buffer.line_of(range.start) != self.buffer.line_of(range.end)
            {
                continue;
            }
            last_end = Some(range.end);
            if touched.binary_search(&i).is_err() {
                last_shown_end = Some(range.end);
                shown.push(Mark {
                    range: range.clone(),
                    item: Label {
                        item: m.item,
                        width: self.label_width(m.item, range.start),
                    },
                });
            }
        }
        self.touched = touched;
        self.display.set_replaced(&self.buffer, shown)
    }

    /// The labeled decorations (indexes into `labeled`) a selection
    /// touches, inside or at either end, while the editor has the focus.
    /// Empty-range labels hide no text and stay shown under a selection.
    fn touched_labels(&self) -> Vec<usize> {
        if !self.focused || self.labeled.is_empty() {
            return Vec::new();
        }
        let mut touched = Vec::new();
        for s in self.selections.all() {
            let (start, end) = (s.start(), s.end());
            touched.extend(
                app_highlight::near(&self.labeled, &self.label_reach, start, end)
                    .filter(|(_, m)| {
                        !m.range.is_empty() && m.range.start <= end && m.range.end >= start
                    })
                    .map(|(i, _)| i),
            );
        }
        touched.sort_unstable();
        touched.dedup();
        touched
    }

    /// How wide decoration `item`'s label at byte `at` is: as its box was
    /// laid out in its font, else as the first box of its look and font
    /// was, else its text in its font.
    fn label_width(&self, item: usize, at: usize) -> f32 {
        let font = self.label_font(at);
        let key = self.label_key(item, font.as_ref());
        if let Some((laid, width)) = self.laid_labels.get(&item)
            && *laid == key
        {
            return *width;
        }
        if let Some(width) = self.label_widths.get(&key) {
            return *width;
        }
        self.decoration_items
            .get(item)
            .and_then(|d| d.label.as_ref())
            .map_or(0.0, |label| self.display.width_at(at, label.as_str()).0)
    }

    /// The font of a label at byte `at`: the decorations' font around it
    /// (the app's size, as spans take it); `None`: the editor's.
    pub(crate) fn label_font(&self, at: usize) -> Option<SpanFont> {
        let scale = self.font_scale.max(f32::EPSILON);
        self.display.font_at(at).map(|font| SpanFont {
            family: font.family.clone(),
            size: font.size / scale,
            weight: font.weight,
        })
    }

    /// The key of the width of decoration `item`'s label drawn in `font`:
    /// its look and its font.
    pub(crate) fn label_key(&self, item: usize, font: Option<&SpanFont>) -> LabelKey {
        let look = self.label_keys.get(item).copied().unwrap_or(0);
        let font = font.map_or(0, |font| {
            let mut hasher = FxHasher::default();
            font.family.as_str().hash(&mut hasher);
            font.size.0.to_bits().hash(&mut hasher);
            font.weight.0.hash(&mut hasher);
            hasher.finish()
        });
        (look, font)
    }

    fn row_is_last_of_line(&self, row: usize) -> bool {
        row + 1 >= self.display.row_count() || self.display.row(row + 1).first
    }

    /// Whether display row `row` has a fold marker in the gutter (folded or
    /// foldable), without running selection or diagnostic lookups.
    pub(crate) fn row_has_fold(&self, row: usize) -> bool {
        if !self.folding || row >= self.display.row_count() {
            return false;
        }
        let info = self.display.row(row);
        if !info.first {
            return false;
        }
        let line = info.line;
        self.display
            .folds()
            .binary_search_by_key(&line, |f| f.start)
            .is_ok()
            || self.can_fold_at(line)
    }

    /// What the gutter shows on row `row`.
    pub(crate) fn gutter_row(&self, row: usize) -> GutterRow {
        if row >= self.display.row_count() {
            return GutterRow::default();
        }
        let info = self.display.row(row);
        if !info.first {
            return GutterRow::default();
        }
        let line = info.line;
        let start = self.buffer.line_start(line);
        let end = self.buffer.line_end(line);
        let active = self
            .selections
            .all()
            .iter()
            .any(|s| s.head >= start && s.head <= end);
        let folded = self
            .display
            .folds()
            .binary_search_by_key(&line, |f| f.start)
            .is_ok();
        let fold = if folded {
            Some(true)
        } else if self.can_fold_at(line) {
            Some(false)
        } else {
            None
        };
        let severity = if self.diagnostics.is_empty() {
            None
        } else {
            diagnostics::line_severities(&self.diagnostics, &self.buffer, line..line + 1)
                .into_iter()
                .next()
                .map(|(_, s)| s)
        };
        GutterRow {
            number: Some(line + 1),
            active,
            fold,
            severity,
        }
    }

    /// Whether a decoration has a gutter mark: the strip of marks is
    /// reserved while one has, so the text does not move as they come.
    pub(crate) fn has_gutter_marks(&self) -> bool {
        self.decoration_items.iter().any(|d| d.gutter.is_some())
    }

    /// Whether a decoration has a mark on the overview ruler.
    pub(crate) fn has_overview_ruler_marks(&self) -> bool {
        self.decoration_items
            .iter()
            .any(|d| d.overview_ruler.is_some())
    }

    /// The last line a non-empty range covers: a range ending at a line's
    /// start (after the line break before it) does not cover that line.
    fn last_line_of(&self, range: &Range<usize>) -> usize {
        let first = self.buffer.line_of(range.start);
        let last = self.buffer.line_of(range.end);
        if last > first && range.end == self.buffer.line_start(last) {
            last - 1
        } else {
            last
        }
    }

    /// The gutter marks on display row `row`, by decoration. Only the
    /// decorations that can reach the row are looked at.
    pub(crate) fn gutter_marks(&self, row: usize) -> Vec<GutterMark> {
        let count = self.display.row_count();
        if row >= count || self.decorations.is_empty() {
            return Vec::new();
        }
        let info = self.display.row(row);
        let (line, first) = (info.line, info.first);
        let last_of_line = self.row_is_last_of_line(row);
        // The lines the row shows: a folded row's are its fold's.
        let end_line = if !last_of_line {
            line + 1
        } else if row + 1 < count {
            self.display.row(row + 1).line
        } else {
            self.buffer.line_count()
        }
        .max(line + 1);
        let low = self.buffer.line_start(line);
        let high = self.buffer.line_end(end_line - 1);
        app_highlight::near(&self.decorations, &self.decoration_reach, low, high)
            .map(|(_, m)| m)
            .filter_map(|m| {
                let gutter = self.decoration_items[m.item].gutter.as_ref()?;
                let place = if gutter.placement == EditorGutterPlacement::Before {
                    let at = self.buffer.line_of(m.range.start);
                    if at < line || at >= end_line {
                        return None;
                    }
                    if at > line {
                        // A boundary inside a fold: the folded row is marked.
                        GutterPlace::Row
                    } else if m.range.start == low {
                        if !first {
                            return None;
                        }
                        GutterPlace::Top
                    } else if last_of_line {
                        GutterPlace::Bottom
                    } else {
                        return None;
                    }
                } else {
                    let from = self.buffer.line_of(m.range.start);
                    let to = self.last_line_of(&m.range);
                    if to < line || from >= end_line {
                        return None;
                    }
                    GutterPlace::Row
                };
                Some(GutterMark {
                    item: m.item,
                    place,
                })
            })
            .collect()
    }

    /// The overview ruler's marks: each decoration with one, its display
    /// rows (`rows`, the first and past the last).
    pub(crate) fn overview_ruler_marks(&self) -> Vec<RulerMark> {
        let count = self.display.row_count();
        self.decorations
            .iter()
            .filter(|m| self.decoration_items[m.item].overview_ruler.is_some())
            .map(|m| {
                let from = self.buffer.line_of(m.range.start);
                let to = if m.range.is_empty() {
                    from
                } else {
                    self.last_line_of(&m.range)
                };
                let start = self.display.line_row(from);
                let end = if to + 1 < self.buffer.line_count() {
                    self.display.line_row(to + 1)
                } else {
                    count
                };
                RulerMark {
                    item: m.item,
                    rows: start..end.max(start + 1),
                }
            })
            .collect()
    }

    /// The rectangles of `range` on rows `rows`, one per row it covers;
    /// `newline` adds a sliver after a row whose line break is selected.
    pub(crate) fn range_rects(
        &self,
        range: Range<usize>,
        rows: Range<usize>,
        newline: bool,
    ) -> Vec<Rect> {
        let mut out = Vec::new();
        if range.is_empty() && !newline {
            return out;
        }
        let before = self.buffer.snapshot();
        let layout = self.display.layout(&before);
        let (first_row, _) = layout.locate(range.start);
        let (last_row, _) = layout.locate(range.end);
        let space = self.display.space_width();
        let composing = self.composing();
        for row in first_row.max(rows.start)..=last_row.min(rows.end.saturating_sub(1)) {
            let info = self.display.row(row);
            let start = range.start.max(info.range.start);
            let end = range.end.min(info.range.end);
            let x0 = if start <= info.range.start {
                px(0.0)
            } else {
                self.display.x_in(&self.buffer, row, start)
            };
            let mut x1 = self.display.x_in(&self.buffer, row, end);
            // The line break, or the wrap, is selected: a sliver past
            // the end.
            if newline && range.end > info.range.end {
                x1 += space;
            }
            if x1 > x0 {
                let rect = Bounds::new(
                    Pt::new(x0, self.display.row_top(row)),
                    Size::new(x1 - x0, self.display.row_height(row)),
                );
                out.push(match &composing {
                    Some(c) => c.shift(row, start..end, rect),
                    None => rect,
                });
            }
        }
        out
    }

    /// The selections' rectangles on `rows`.
    pub(crate) fn selection_rects(&self, rows: Range<usize>) -> Vec<Rect> {
        let mut out = Vec::new();
        for s in self.selections.all() {
            if s.is_empty() {
                continue;
            }
            out.extend(self.range_rects(s.range(), rows.clone(), true));
        }
        out
    }

    /// The carets on `rows`: their top left and height (the caret is 2
    /// points wide and its row tall).
    pub(crate) fn caret_points(&self, rows: Range<usize>) -> Vec<(Pt<Points>, Points)> {
        let before = self.buffer.snapshot();
        let layout = self.display.layout(&before);
        self.selections
            .all()
            .iter()
            .map(|s| layout.locate(s.head))
            .filter(|(row, _)| rows.contains(row))
            .map(|(row, x)| {
                (
                    Pt::new(x, self.display.row_top(row)),
                    self.display.row_height(row),
                )
            })
            .collect()
    }

    /// The rows the carets are on (the active lines' rows: every row of
    /// their lines).
    pub(crate) fn active_rows(&self, rows: Range<usize>) -> Vec<usize> {
        let mut out = Vec::new();
        for s in self.selections.all() {
            if !s.is_empty() {
                continue;
            }
            let line = self.buffer.line_of(s.head);
            let first = self.display.line_row(line);
            let mut row = first;
            while row < self.display.row_count() && (row == first || !self.display.row(row).first) {
                if rows.contains(&row) && !out.contains(&row) {
                    out.push(row);
                }
                row += 1;
            }
        }
        out
    }

    /// The search matches' rectangles on `rows`, with whether each is the
    /// current one.
    pub(crate) fn match_rects(&self, rows: Range<usize>) -> Vec<(Rect, bool)> {
        let current = self.current_match();
        let (start, end) = self.rows_offsets(rows.clone());
        let mut i = self.matches.partition_point(|m| m.end < start);
        let mut out = Vec::new();
        while let Some(m) = self.matches.get(i).filter(|m| m.start <= end) {
            // Those past a very long row's cut show nowhere.
            let row = self.display.row_of(&self.buffer, m.start);
            let shown = self.display.row(row).range.end;
            if m.start >= self.display.drawn(&self.buffer, row).end && m.end <= shown {
                i += self.matches[i..].partition_point(|m| m.end <= shown).max(1);
                continue;
            }
            for r in self.range_rects(m.clone(), rows.clone(), false) {
                out.push((r, current == Some(i)));
            }
            i += 1;
        }
        out
    }

    /// What a diagnostic over `range` marks: the range, else the char
    /// after it, else the one before it (the end of a line).
    fn marked_range(&self, mut range: Range<usize>) -> Range<usize> {
        if range.is_empty() {
            let next = movement::next_grapheme(&self.buffer, range.start);
            let line_end = self.buffer.line_end(self.buffer.line_of(range.start));
            range.end = next.min(line_end.max(range.start));
            if range.is_empty() && range.start > 0 {
                let line_start = self.buffer.line_start(self.buffer.line_of(range.start));
                range.start = movement::prev_grapheme(&self.buffer, range.start).max(line_start);
            }
        }
        range
    }

    /// The marks on `rows` of the diagnostics with no text to underline
    /// (on an empty line): a space wide line under the row, and their
    /// severity. The others underline their text (`row_content`).
    pub(crate) fn diagnostic_rects(
        &self,
        rows: Range<usize>,
    ) -> Vec<(Rect, EditorDiagnosticSeverity)> {
        let (start, end) = self.rows_offsets(rows.clone());
        let composing = self.composing();
        let mut out = Vec::new();
        for mark in self.diagnostics_near(start, end) {
            if mark.range.end < start {
                continue;
            }
            if SpanTags::of(&mark.item).severity.is_none() {
                continue;
            }
            let range = self.marked_range(mark.range.clone());
            if !range.is_empty() {
                continue;
            }
            let at = self.caret_point(range.start);
            let row = self.display.row_at_y(at.y);
            if !rows.contains(&row) {
                continue;
            }
            let size = Size::new(self.display.space_width(), self.display.row_height(row));
            let mut rect = Bounds::new(at, size);
            if let Some(c) = &composing {
                rect = c.shift(row, range.clone(), rect);
            }
            out.push((rect, mark.item.severity));
        }
        out
    }

    /// The bracket at the primary caret and its partner: their
    /// rectangles.
    pub(crate) fn bracket_rects(&self, rows: Range<usize>) -> Vec<Rect> {
        let primary = self.selections.primary();
        if !primary.is_empty() {
            return Vec::new();
        }
        let Some((open, close)) =
            movement::matching_bracket(&self.buffer, primary.head, self.language.brackets)
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for at in [open, close] {
            let end = movement::next_grapheme(&self.buffer, at);
            out.extend(self.range_rects(at..end, rows.clone(), false));
        }
        out
    }

    /// The indent guides on `rows`: their x and the rows they span (one
    /// guide per level of the lines' indentation, blank lines taking the
    /// next line's).
    pub(crate) fn indent_guides(&self, rows: Range<usize>) -> Vec<(Points, Range<usize>)> {
        let tab = self.options.tab_size.max(1) as usize;
        let space = self.display.space_width();
        let mut columns: Vec<Option<usize>> = Vec::new();
        for row in rows.clone() {
            if row >= self.display.row_count() {
                columns.push(Some(0));
                continue;
            }
            let info = self.display.row(row);
            if !info.first {
                columns.push(None);
                continue;
            }
            columns.push(Some(self.indent_columns(info.line)));
        }
        // Blank lines take the indentation around them.
        for i in 0..columns.len() {
            if columns[i] == Some(usize::MAX) {
                let next = columns[i..]
                    .iter()
                    .flatten()
                    .find(|c| **c != usize::MAX)
                    .copied()
                    .unwrap_or(0);
                let prev = columns[..i]
                    .iter()
                    .rev()
                    .flatten()
                    .find(|c| **c != usize::MAX)
                    .copied()
                    .unwrap_or(0);
                columns[i] = Some(next.min(prev));
            }
        }
        let mut out: Vec<(Points, Range<usize>)> = Vec::new();
        let mut open: Vec<(usize, usize)> = Vec::new(); // (level, first row)
        let mut last_indent = 0usize;
        for (i, row) in rows.clone().enumerate() {
            let indent = match columns.get(i).copied().flatten() {
                Some(c) => c,
                None => last_indent,
            };
            last_indent = indent;
            let levels = indent / tab;
            while open.len() > levels {
                let (level, first) = open.pop().unwrap_or_default();
                out.push((space * (level * tab) as f32, first..row));
            }
            while open.len() < levels {
                open.push((open.len(), row));
            }
        }
        for (level, first) in open {
            out.push((space * (level * tab) as f32, first..rows.end));
        }
        out.retain(|(_, r)| !r.is_empty());
        // A guide stops at a block and goes on past it: the block is not
        // text.
        if self.display.has_blocks() {
            out = out
                .into_iter()
                .flat_map(|(x, rows)| {
                    let mut pieces = Vec::new();
                    let mut start = rows.start;
                    for row in rows.start + 1..rows.end {
                        if self.display.room_before(row) {
                            pieces.push((x, start..row));
                            start = row;
                        }
                    }
                    pieces.push((x, start..rows.end));
                    pieces
                })
                .collect();
        }
        out
    }

    /// The columns of `line`'s indentation, `usize::MAX` for a blank line.
    fn indent_columns(&self, line: usize) -> usize {
        let tab = self.options.tab_size.max(1) as usize;
        let mut columns = 0;
        for ch in self.buffer.chars_at(self.buffer.line_start(line)) {
            match ch {
                ' ' => columns += 1,
                '\t' => columns = (columns / tab + 1) * tab,
                '\n' => return usize::MAX,
                _ => return columns,
            }
        }
        usize::MAX
    }

    /// The text offsets rows `rows` draw.
    fn rows_offsets(&self, rows: Range<usize>) -> (usize, usize) {
        let count = self.display.row_count();
        if count == 0 {
            return (0, 0);
        }
        let first = self.display.row(rows.start.min(count - 1)).range.start;
        let last = rows.end.saturating_sub(1).min(count - 1);
        (first, self.display.drawn(&self.buffer, last).end)
    }

    /// The size of the rows' box: the widest row (without soft wrap) and
    /// every row's height.
    pub(crate) fn content_size(&self) -> Size<Points> {
        Size::new(
            self.display.widest_row() + self.display.space_width() * 2.0,
            self.display.rows_height(),
        )
    }

    /// Clears what the app set that refers to the old text (a new value
    /// from the app).
    pub(crate) fn primary_head(&self) -> usize {
        self.selections.primary().head
    }

    /// The built-in language a name or path names (the controller also
    /// finds the engine's own: `languages::resolve`).
    #[cfg(test)]
    pub(crate) fn language_for(name: Option<&str>) -> &'static LanguageConfig {
        super::language::language(name.unwrap_or(""))
    }

    /// The marks of the whitespace on `rows` (`showWhitespaces`): where
    /// each run of spaces or tab is and what shows there, a `·` per space
    /// and a `→` per tab.
    pub(crate) fn whitespace_marks(&self, rows: Range<usize>) -> Vec<(Rect, String)> {
        let count = self.display.row_count();
        let composing = self.composing();
        let mut out = Vec::new();
        for row in rows.start.min(count)..rows.end.min(count) {
            let (top, lh) = (self.display.row_top(row), self.display.row_height(row));
            for ws in self.display.whitespace(&self.buffer, row) {
                let mark = if ws.tab {
                    "→".to_owned()
                } else {
                    "·".repeat(ws.count)
                };
                let span = ws.start..ws.start + if ws.tab { 1 } else { ws.count };
                let rect = Bounds::new(Pt::new(ws.x, top), Size::new(ws.width, lh));
                match &composing {
                    // A composition inside a run of spaces splits it: the
                    // spaces after it move aside.
                    Some(c) if c.row == row && span.start < c.at && c.at < span.end => {
                        let before = c.at - span.start;
                        let width = ws.width * (before as f32 / ws.count as f32);
                        out.push((
                            Bounds::new(rect.origin, Size::new(width, lh)),
                            "·".repeat(before),
                        ));
                        out.push((
                            Bounds::new(
                                Pt::new(rect.origin.x + width + c.width, rect.origin.y),
                                Size::new(ws.width - width, lh),
                            ),
                            "·".repeat(ws.count - before),
                        ));
                    }
                    Some(c) => out.push((c.shift(row, span, rect), mark)),
                    None => out.push((rect, mark)),
                }
            }
        }
        out
    }

    /// The x of each ruler at `columns` in the rows' box (a column is a
    /// space wide).
    pub(crate) fn ruler_xs(&self, columns: &[u32]) -> Vec<Points> {
        let space = self.display.space_width();
        columns.iter().map(|c| space * *c as f32).collect()
    }
}

// It times syntect too.
#[cfg(all(test, feature = "highlight"))]
mod bench {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::editor::commands::Outcome;

    /// `n` lines of Rust-like code.
    fn source(n: usize) -> String {
        let mut text = String::from("fn main() {\n");
        for i in 0..n {
            text.push_str(&format!(
                "    let value_{i} = compute({i}, \"row {i}\") + offset; // line {i}\n"
            ));
        }
        text.push_str("}\n");
        text
    }

    fn state(text: &str) -> State {
        let font = Font {
            family: "monospace".into(),
            size: px(13.0),
            weight: FontWeight::NORMAL,
            line_height: px(20.0),
        };
        let measure: Rc<dyn Fn(&str) -> Points> =
            Rc::new(|s: &str| px(s.chars().count() as f32 * 8.0));
        State::new(
            text,
            State::language_for(Some("rust")),
            EditOptions::default(),
            font,
            measure,
        )
    }

    fn time<R>(label: &str, f: impl FnOnce() -> R) -> R {
        let start = Instant::now();
        let r = f();
        eprintln!("{label}: {:?}", start.elapsed());
        r
    }

    /// The costs of a 200 000 line text: opening it, typing in it, finding
    /// in it and highlighting it.
    #[test]
    #[ignore]
    fn bench_large_text() {
        let text = time("source", || source(200_000));
        eprintln!("{} bytes", text.len());
        let mut st = time("State::new", || state(&text));
        time("buffer.text", || st.buffer.text());
        time("fold candidates", || st.fold_candidates().len());
        time("content size", || st.content_size());
        let end = st.buffer.len();
        st.selections = Selections::single(Selection::caret(end / 2));
        for round in 0..3 {
            time(&format!("type {round}"), || {
                if let Outcome::Edited(changes) = st.editing(40, |e| e.insert("x")) {
                    st.changed(&changes);
                }
            });
        }
        st.search = Some(EditorSearch {
            query: "offset".into(),
            ..Default::default()
        });
        time("find", || st.find());
        time("type with a search", || {
            if let Outcome::Edited(changes) = st.editing(40, |e| e.insert("y")) {
                st.changed(&changes);
            }
        });
        Highlighter::load();
        let mut h = Highlighter::new("rs").unwrap();
        let rope = st.buffer.rope().clone();
        {
            use syntect::parsing::{ParseState, ScopeStack};
            let syntax = crate::syntax::find_syntax("rs").unwrap();
            let set = crate::syntax::syntaxes();
            let lines: Vec<String> = text
                .split_inclusive('\n')
                .take(20_000)
                .map(String::from)
                .collect();
            time("raw syntect, 20 000 lines", || {
                let mut parser = ParseState::new(syntax);
                let mut scopes = ScopeStack::new();
                for line in &lines {
                    for (_, op) in parser.parse_line(line, set).unwrap() {
                        let _ = scopes.apply(&op);
                    }
                }
            });
            time("raw syntect + state clones, 20 000 lines", || {
                let mut parser = ParseState::new(syntax);
                let mut scopes = ScopeStack::new();
                let mut kept = Vec::new();
                for line in &lines {
                    for (_, op) in parser.parse_line(line, set).unwrap() {
                        let _ = scopes.apply(&op);
                    }
                    kept.push((parser.clone(), scopes.clone()));
                }
                kept.len()
            });
            let mut h = Highlighter::new("rs").unwrap();
            let rope = st.buffer.rope().clone();
            time("ours, 20 000 lines", || {
                h.highlight(&rope, 19_999, Duration::from_secs(100))
            });
        }
        time("highlight the first screen", || {
            h.highlight(&rope, 60, Duration::from_secs(10))
        });
        let mut far = Highlighter::new("rs").unwrap();
        let first = 199_000;
        let guess = far
            .guess(
                &rope,
                first - 40,
                st.buffer.line_start(first - 40),
                first + 60,
            )
            .unwrap();
        time("guess 100 lines at line 199 000", || {
            far.guessed(guess.run())
        });
        if std::env::var_os("NSH_BENCH_ALL").is_some() {
            time("highlight to the end", || {
                h.highlight(&rope, st.buffer.line_count() - 1, Duration::from_secs(100))
            });
        }
    }
}

/// A labeled decoration's look (its label, classes and style), which
/// decides its box's width; 0 without a label.
fn label_key(decoration: &EditorDecoration) -> u64 {
    let Some(label) = &decoration.label else {
        return 0;
    };
    let mut hasher = FxHasher::default();
    label.as_str().hash(&mut hasher);
    decoration
        .label_class
        .as_ref()
        .map(|c| c.as_str())
        .hash(&mut hasher);
    format!("{:?}", decoration.label_style).hash(&mut hasher);
    hasher.finish().max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::{
        buffer::EditKind,
        commands::Outcome,
        display::{DRAWN_CHARS, units},
    };

    /// Folds by indentation: lines 0..=4 under line 0, 1..=2 under line 1.
    const TEXT: &str = "fn a() {\n    if x {\n        y();\n    }\n    z();\n}\nw\n";

    fn state(text: &str) -> State {
        let font = Font {
            family: "monospace".into(),
            size: px(13.0),
            weight: FontWeight::NORMAL,
            line_height: px(20.0),
        };
        let measure: Rc<dyn Fn(&str) -> Points> =
            Rc::new(|text: &str| px(text.chars().count() as f32 * 8.0));
        State::new(
            text,
            &crate::editor::language::PLAIN_TEXT,
            EditOptions::default(),
            font,
            measure,
        )
    }

    #[test]
    fn a_wrapped_rows_carets_and_selections_count_its_indent_once() {
        let mut st = state("    aaaa bbbb cccc dddd\n");
        st.display.set_wrap_width(Some(px(80.0)));
        st.relayout();
        // The line wraps; its continuation rows start at its indentation.
        let row = st.display.row(1);
        assert!(!row.first && row.indent == px(32.0), "{:?}", row.indent);
        let start = row.range.start;
        // A caret after the row's first char: the indent and one char.
        let caret = st.caret_point(start + 1);
        assert_eq!(caret, Pt::new(px(40.0), px(20.0)));
        // A press there finds it again.
        assert_eq!(st.offset_at(Pt::new(px(41.0), px(30.0))), start + 1);
        // Selecting the line covers the first row to its end, not to
        // where the next row starts.
        let first_end = st.display.row(0).range.end;
        let rects = st.range_rects(0..first_end + 2, 0..3, false);
        assert_eq!(
            rects[0].size.width,
            st.display.x_in(&st.buffer, 0, first_end)
        );
        assert_eq!(rects[1].origin.x, px(0.0));
        assert_eq!(rects[1].size.width, px(48.0));
    }

    #[test]
    fn replace_all_reaches_matches_past_the_limit() {
        let lines = MATCH_LIMIT + 2_000;
        let text = "x\n".repeat(lines);
        let mut st = state(&text);
        st.set_search(Some(EditorSearch::new("x".to_owned())));
        assert_eq!(st.matches.len(), MATCH_LIMIT);
        assert_eq!(st.search_result().count, MATCH_LIMIT as u32);
        assert_eq!(st.matches_to_replace().len(), lines);

        // A search in a selection past the limit counts, highlights, finds,
        // and replaces every match in that selection.
        let from = (MATCH_LIMIT + 1_000) * 2;
        st.selections = Selections::single(Selection::new(from, text.len()));
        let mut scoped = EditorSearch::new("x".to_owned());
        scoped.in_selection = true;
        st.set_search(Some(scoped.clone()));
        assert_eq!(st.matches.len(), 1_000);
        assert!(st.matches.iter().all(|r| r.start >= from));
        assert_eq!(
            st.search_result(),
            EditorSearchResult {
                count: 1_000,
                current: None,
                error: None,
            }
        );
        assert!(st.compiled.complete());
        assert!(st.match_rects(0..lines - 1_000).is_empty());
        assert_eq!(st.match_rects(lines - 1_000..lines).len(), 1_000);
        let ranges = st.matches_to_replace();
        assert_eq!(ranges.len(), 1_000);
        assert!(ranges.iter().all(|r| r.start >= from));

        // A selection larger than the limit still caps display matches while
        // replace all covers the whole selection.
        let wide_from = 1_000 * 2;
        st.search_scope = None;
        st.selections = Selections::single(Selection::new(wide_from, text.len()));
        st.set_search(Some(scoped));
        assert_eq!(st.matches.len(), MATCH_LIMIT);
        assert_eq!(st.search_result().count, MATCH_LIMIT as u32);
        assert!(!st.compiled.complete());
        let wide_ranges = st.matches_to_replace();
        assert_eq!(wide_ranges.len(), lines - 1_000);
        assert!(wide_ranges.iter().all(|r| r.start >= wide_from));
    }

    fn pairs(folds: &[FoldRange]) -> Vec<(usize, usize)> {
        folds.iter().map(|f| (f.start, f.end)).collect()
    }

    fn insert(st: &mut State, at: usize, text: &str) {
        let selections = st.selections.clone();
        let changes = st.buffer.edit(
            vec![(at..at, text.to_owned())],
            &selections,
            &selections,
            EditKind::Typing,
        );
        st.changed(&changes);
    }

    #[test]
    fn folds_inside_a_fold_stay_folded() {
        let mut st = state(TEXT);
        assert!(st.set_fold(1, Some(true)));
        assert!(st.set_fold(0, Some(true)));
        assert_eq!(pairs(st.folded()), vec![(0, 4), (1, 2)]);
        assert_eq!(pairs(st.display.folds()), vec![(0, 4)]);
        // Folding again changes nothing.
        assert!(!st.set_fold(0, Some(true)));
        // Unfolding the outer fold shows the inner one folded.
        assert!(st.set_fold(0, None));
        assert_eq!(pairs(st.display.folds()), vec![(1, 2)]);
        assert!(st.display.is_hidden(2) && !st.display.is_hidden(3));
    }

    #[test]
    fn folding_inside_a_block_folds_it() {
        let mut st = state(TEXT);
        // No fold starts on line 4: the innermost one it is in folds.
        assert!(st.set_fold(4, Some(true)));
        assert_eq!(pairs(st.folded()), vec![(0, 4)]);
        assert!(!st.set_fold(6, Some(true)));
        // Unfolding a hidden line unfolds what hides it.
        assert!(st.set_fold(2, Some(false)));
        assert!(st.folded().is_empty());
    }

    #[test]
    fn recursive_folds_and_levels() {
        let mut st = state(TEXT);
        assert!(st.fold_recursive(0));
        assert_eq!(pairs(st.folded()), vec![(0, 4), (1, 2)]);
        assert!(st.unfold_recursive(0));
        assert!(st.folded().is_empty());
        assert!(!st.unfold_recursive(6));

        assert!(st.fold_level(2));
        assert_eq!(pairs(st.folded()), vec![(1, 2)]);
        assert!(!st.fold_level(3));
        assert!(st.fold_level(1));
        assert_eq!(pairs(st.folded()), vec![(0, 4), (1, 2)]);
        st.fold_all(false);
        assert!(st.folded().is_empty() && st.display.folds().is_empty());
        st.fold_all(true);
        assert_eq!(pairs(st.folded()), vec![(0, 4), (1, 2)]);
    }

    #[test]
    fn carets_leave_what_folds() {
        let mut st = state(TEXT);
        let inside = st.buffer.line_start(2) + 4;
        st.selections = Selections::single(Selection::new(st.buffer.line_start(1), inside));
        assert!(st.set_fold(1, Some(true)));
        let end_of_first = st.buffer.line_end(1);
        assert_eq!(st.selections.all(), &[Selection::caret(end_of_first)]);
    }

    #[test]
    fn a_selections_lines_fold() {
        let mut st = state(TEXT);
        // Lines 4 and 5, the selection ending at line 6's start.
        let (start, end) = (st.buffer.line_start(4), st.buffer.line_start(6));
        st.selections = Selections::single(Selection::new(start, end));
        assert!(st.fold_selections());
        assert_eq!(pairs(st.folded()), vec![(4, 5)]);
        assert_eq!(st.gutter_row(st.display.line_row(4)).fold, Some(true));
        // A selection on one line folds nothing.
        st.fold_all(false);
        st.selections = Selections::single(Selection::new(start, start + 2));
        assert!(!st.fold_selections());
        // Any lines fold by hand; lines crossing a folded range's end do
        // not.
        assert!(st.fold_lines(5, 6));
        assert!(!st.fold_lines(4, 5));
        assert_eq!(pairs(st.folded()), vec![(5, 6)]);
        assert!(st.fold_lines(4, 6));
        assert_eq!(pairs(st.folded()), vec![(4, 6), (5, 6)]);
    }

    #[test]
    fn folds_follow_edits() {
        let mut st = state(TEXT);
        st.set_fold(1, Some(true));
        // A line inserted above shifts the fold.
        insert(&mut st, 0, "// c\n");
        assert_eq!(pairs(st.folded()), vec![(2, 3)]);
        assert_eq!(pairs(st.display.folds()), vec![(2, 3)]);
        // An edit on an outer fold's first line unfolds it; the fold
        // inside it stays folded and hides its lines now.
        st.fold_recursive(1);
        assert_eq!(pairs(st.folded()), vec![(1, 5), (2, 3)]);
        let at = st.buffer.line_start(1);
        insert(&mut st, at, "x");
        assert_eq!(pairs(st.folded()), vec![(2, 3)]);
        assert_eq!(pairs(st.display.folds()), vec![(2, 3)]);
        assert!(st.display.is_hidden(3) && !st.display.is_hidden(2));
    }

    #[test]
    fn the_apps_ranges_replace_the_indentation() {
        let mut st = state(TEXT);
        st.set_app_folds(Some(vec![FoldRange { start: 0, end: 5 }]));
        assert_eq!(pairs(st.fold_candidates()), vec![(0, 5)]);
        assert_eq!(st.fold_at(1), None);
        // Carried through edits until the app gives new ones: lines
        // inserted inside a range grow it.
        let at = st.buffer.line_start(2);
        insert(&mut st, at, "\n");
        assert_eq!(pairs(st.fold_candidates()), vec![(0, 6)]);
        st.set_app_folds(Some(Vec::new()));
        assert!(st.fold_candidates().is_empty());
        st.set_app_folds(None);
        assert_eq!(pairs(st.fold_candidates()), vec![(0, 5), (1, 3)]);
    }

    #[test]
    fn the_apps_folds() {
        let mut st = state(TEXT);
        let ranges = vec![
            FoldRange { start: 1, end: 2 },
            FoldRange { start: 0, end: 4 },
        ];
        assert!(st.set_folds(ranges.clone()));
        assert!(!st.set_folds(ranges));
        assert_eq!(pairs(st.folded()), vec![(0, 4), (1, 2)]);
        // Revealing a hidden line unfolds every fold hiding it.
        let offset = st.buffer.line_start(2);
        st.reveal(offset);
        assert!(st.folded().is_empty());
        // Folding turned off forgets the folds and refuses new ones.
        st.set_folds(vec![FoldRange { start: 0, end: 4 }]);
        st.folding = false;
        st.clear_folds();
        assert!(st.folded().is_empty() && st.display.folds().is_empty());
        assert!(!st.set_folds(vec![FoldRange { start: 0, end: 4 }]));
        assert!(!st.fold_recursive(0));
    }

    fn decorate(st: &mut State, items: Vec<EditorDecoration>) {
        let indexes: Vec<usize> = (0..items.len()).collect();
        let marks = diagnostics::resolve(&st.buffer, &indexes, |i| items[*i].range);
        st.set_decorations(marks, items);
    }

    fn decoration(line: u32, from: u32, to: u32) -> EditorDecoration {
        EditorDecoration {
            range: crate::editor::EditorRange::new(
                EditorPosition::new(line, from),
                EditorPosition::new(line, to),
            ),
            ..Default::default()
        }
    }

    fn spans(st: &State, line: usize) -> Vec<(String, Option<Token>, usize)> {
        st.row_content(st.display.line_row(line), st.composing().as_ref())
            .spans
            .into_iter()
            .map(|span| (span.text, span.token, span.decorations.len()))
            .collect()
    }

    #[test]
    fn the_apps_tokens_color_the_text() {
        use crate::editor::EditorToken;
        let mut st = state("let x = 1;\nfn f() {}\n");
        let keyword = EditorDecoration {
            token: Some(EditorToken::Keyword),
            ..decoration(0, 0, 3)
        };
        // A token inside another: the inner one wins its range.
        let outer = EditorDecoration {
            token: Some(EditorToken::String),
            ..decoration(1, 0, 9)
        };
        let inner = EditorDecoration {
            token: Some(EditorToken::Title),
            ..decoration(1, 3, 4)
        };
        // A class alone styles over the syntax's token, not instead of it.
        let class = EditorDecoration {
            class: Some("underline".into()),
            ..decoration(0, 8, 9)
        };
        decorate(&mut st, vec![keyword, outer, inner, class]);
        assert_eq!(
            spans(&st, 0),
            vec![
                ("let".to_owned(), Some(Token::Keyword), 1),
                (" x = ".to_owned(), None, 0),
                ("1".to_owned(), None, 1),
                (";".to_owned(), None, 0),
            ]
        );
        assert_eq!(
            spans(&st, 1),
            vec![
                ("fn ".to_owned(), Some(Token::String), 1),
                ("f".to_owned(), Some(Token::Title), 2),
                ("() {}".to_owned(), Some(Token::String), 1),
            ]
        );
    }

    #[test]
    fn a_composition_keeps_its_rows_decorations() {
        use crate::editor::EditorToken;
        let mut st = state("hello world\nnext\n");
        let bold = EditorDecoration {
            class: Some("font-bold".into()),
            line_class: Some("bg-amber-100".into()),
            ..decoration(0, 0, 5)
        };
        let keyword = EditorDecoration {
            token: Some(EditorToken::Keyword),
            ..decoration(1, 0, 4)
        };
        decorate(&mut st, vec![bold, keyword]);
        let composed = |st: &mut State, at: usize| {
            st.selections = Selections::single(Selection::caret(at));
            st.composition = Some("ni".to_owned());
            let row = st.display.line_row(st.buffer.line_of(at));
            let spans = st
                .row_content(row, st.composing().as_ref())
                .spans
                .into_iter()
                .map(|s| (s.text, s.token, s.decorations.len(), s.composition))
                .collect::<Vec<_>>();
            st.composition = None;
            spans
        };
        let plain = |text: &str, decorations| (text.to_owned(), None, decorations, false);
        let ni = |token, decorations| ("ni".to_owned(), token, decorations, true);
        // At the end of the line: the decorations before it stay, and the
        // composition, after the bold range, is plain.
        assert_eq!(
            composed(&mut st, 11),
            vec![plain("hello", 1), plain(" world", 0), ni(None, 0)]
        );
        // Inside a decoration, the composition takes it (as its commit
        // will) and what follows keeps it.
        assert_eq!(
            composed(&mut st, 2),
            vec![
                plain("he", 1),
                ni(None, 1),
                plain("llo", 1),
                plain(" world", 0)
            ]
        );
        // At a decoration's start or end, the composition is outside it.
        assert_eq!(
            composed(&mut st, 0),
            vec![ni(None, 0), plain("hello", 1), plain(" world", 0)]
        );
        assert_eq!(
            composed(&mut st, 5),
            vec![plain("hello", 1), ni(None, 0), plain(" world", 0)]
        );
        // The app's token colors a composition inside its range.
        assert_eq!(
            composed(&mut st, 14),
            vec![
                ("ne".to_owned(), Some(Token::Keyword), 1, false),
                ni(Some(Token::Keyword), 1),
                ("xt".to_owned(), Some(Token::Keyword), 1, false),
            ]
        );
        // The row's line style stays; other rows show only their own text.
        st.selections = Selections::single(Selection::caret(11));
        st.composition = Some("ni".to_owned());
        assert_eq!(
            st.row_content(st.display.line_row(0), st.composing().as_ref())
                .line_decorations,
            vec![0]
        );
        assert_eq!(
            spans(&st, 1),
            vec![("next".to_owned(), Some(Token::Keyword), 1)]
        );
    }

    /// A composition read before an edit moved its byte (#4825): two bytes
    /// replaced by three put its old place inside a char of the new text.
    #[test]
    fn a_composition_from_before_an_edit_slices_no_char_apart() {
        let mut st = state("ab一二三\n");
        st.selections = Selections::single(Selection::new(0, 2));
        st.composition = Some("da".to_owned());
        let stale = st.composing().unwrap();
        assert_eq!(stale.at, 2);
        let text = |st: &State| -> String {
            st.row_content(0, Some(&stale))
                .spans
                .into_iter()
                .map(|s| s.text)
                .collect()
        };
        // The commit: the composition ends and its text replaces the
        // selection; the row is read before `composing` catches up.
        st.composition = None;
        if let Outcome::Edited(changes) = st.editing(1, |e| e.insert("大")) {
            st.changed(&changes);
        }
        assert_eq!(text(&st), "大一二三");
        // Still composing (the app set the text meanwhile): its place is
        // clipped to the char it is in.
        st.composition = Some("da".to_owned());
        assert_eq!(text(&st), "da大一二三");
    }

    #[test]
    fn a_composition_takes_the_font_its_commit_will() {
        // The heading's 26 points are twice the editor's 13: 16 points a
        // char and a row 40 tall.
        let mut st = state("hello world\nnext\n");
        let heading = EditorDecoration {
            font_size: Some(px(26.0)),
            ..decoration(0, 0, 5)
        };
        decorate(&mut st, vec![heading]);
        let big = Some(SpanFont {
            family: "monospace".into(),
            size: px(26.0),
            weight: FontWeight::NORMAL,
        });
        let compose = |st: &mut State, at: usize| {
            st.selections = Selections::single(Selection::caret(at));
            st.composition = Some("ni".to_owned());
        };
        let fonts = |st: &State| -> Vec<(String, Option<SpanFont>, bool)> {
            st.row_content(0, st.composing().as_ref())
                .spans
                .into_iter()
                .map(|s| (s.text, s.font, s.composition))
                .collect()
        };
        // Inside the heading: in its font, as wide as it draws there.
        compose(&mut st, 2);
        assert_eq!(st.composing().map(|c| c.width), Some(px(32.0)));
        assert_eq!(
            fonts(&st),
            vec![
                ("he".to_owned(), big.clone(), false),
                ("ni".to_owned(), big.clone(), true),
                ("llo".to_owned(), big.clone(), false),
                (" world".to_owned(), None, false),
            ]
        );
        // What follows moves aside by that width, on the row's own top and
        // height.
        let rect = st.range_rects(3..5, 0..2, false)[0];
        assert_eq!(
            (rect.origin.x, rect.origin.y, rect.size.height),
            (px(80.0), px(0.0), px(40.0))
        );
        // At the heading's end, outside it: the editor's font.
        compose(&mut st, 5);
        assert_eq!(st.composing().map(|c| c.width), Some(px(16.0)));
        assert_eq!(fonts(&st)[1], ("ni".to_owned(), None, true));
        // On the row below the tall one, the marks keep that row's place.
        compose(&mut st, 13);
        let rect = st.range_rects(14..16, 0..2, false)[0];
        assert_eq!(
            (rect.origin.x, rect.origin.y, rect.size.height),
            (px(32.0), px(40.0), px(20.0))
        );
    }

    #[test]
    fn a_composition_moves_the_marks_after_it_aside() {
        // Every char is 8 points wide: "ni" is 16.
        let mut st = state("ab cd ef\na  b\n");
        let compose = |st: &mut State, anchor: usize, head: usize| {
            st.selections = Selections::single(Selection {
                anchor,
                head,
                ..Selection::caret(head)
            });
            st.composition = Some("ni".to_owned());
        };
        let xs = |rects: Vec<Rect>| -> Vec<(f32, f32)> {
            rects
                .into_iter()
                .map(|r| (r.origin.x.0, r.size.width.0))
                .collect()
        };
        compose(&mut st, 3, 3);
        assert_eq!(
            st.composing().map(|c| (c.row, c.at, c.width)),
            Some((0, 3, px(16.0)))
        );
        // Before the caret: as it is; after it: aside; across it: wider.
        assert_eq!(xs(st.range_rects(0..2, 0..2, false)), vec![(0.0, 16.0)]);
        assert_eq!(xs(st.range_rects(3..5, 0..2, false)), vec![(40.0, 16.0)]);
        assert_eq!(xs(st.range_rects(0..8, 0..2, false)), vec![(0.0, 80.0)]);
        // Other rows stay.
        assert_eq!(xs(st.range_rects(9..10, 0..2, false)), vec![(0.0, 8.0)]);
        // A selection ending at the caret stays, one starting there (a
        // reversed one) moves aside.
        compose(&mut st, 1, 3);
        assert_eq!(xs(st.selection_rects(0..2)), vec![(8.0, 16.0)]);
        compose(&mut st, 5, 3);
        assert_eq!(xs(st.selection_rects(0..2)), vec![(40.0, 16.0)]);
        // The space before the caret stays, the one after it moves aside.
        compose(&mut st, 3, 3);
        let marks = |st: &State| -> Vec<(f32, f32, String)> {
            st.whitespace_marks(0..2)
                .into_iter()
                .map(|(r, mark)| (r.origin.x.0, r.size.width.0, mark))
                .collect()
        };
        let dot = |x: f32, width: f32, mark: &str| (x, width, mark.to_owned());
        assert_eq!(
            marks(&st),
            vec![
                dot(16.0, 8.0, "·"),
                dot(56.0, 8.0, "·"),
                dot(8.0, 16.0, "··")
            ]
        );
        // Inside a run of spaces, the run splits around the composition.
        compose(&mut st, 11, 11);
        assert_eq!(
            marks(&st),
            vec![
                dot(16.0, 8.0, "·"),
                dot(40.0, 8.0, "·"),
                dot(8.0, 8.0, "·"),
                dot(32.0, 8.0, "·"),
            ]
        );
        // Without a composition, nothing moves.
        st.composition = None;
        assert_eq!(xs(st.range_rects(3..5, 0..2, false)), vec![(24.0, 16.0)]);
    }

    #[test]
    fn rows_find_their_decorations_among_many() {
        let text: String = (0..2000).map(|i| format!("line {i}\n")).collect();
        let mut st = state(&text);
        let mut items: Vec<EditorDecoration> = (0..2000)
            .map(|line| EditorDecoration {
                class: Some("font-bold".into()),
                ..decoration(line, 0, 4)
            })
            .collect();
        // One long decoration from line 10 to line 1500, behind the rows.
        items.push(EditorDecoration {
            range: crate::editor::EditorRange::new(
                EditorPosition::new(10, 0),
                EditorPosition::new(1500, 0),
            ),
            line_class: Some("bg-muted".into()),
            ..Default::default()
        });
        decorate(&mut st, items);
        assert_eq!(
            spans(&st, 1200),
            vec![("line".to_owned(), None, 1), (" 1200".to_owned(), None, 0)]
        );
        let row = st.display.line_row(1200);
        assert_eq!(st.row_content(row, None).line_decorations, vec![2000]);
        let row = st.display.line_row(1600);
        assert!(st.row_content(row, None).line_decorations.is_empty());
        // Edits keep the window right: a line inserted above shifts all.
        insert(&mut st, 0, "\n");
        assert_eq!(spans(&st, 1201)[0], ("line".to_owned(), None, 1));
    }

    #[test]
    fn a_whole_line_range_ending_at_the_next_lines_start_styles_that_line_only() {
        let mut st = state("a\nb\nc\n");
        let line = |from: (u32, u32), to: (u32, u32)| EditorDecoration {
            line_class: Some("bg-muted".into()),
            ..marked(from, to)
        };
        // Line 1 with its break, as a whole-line selection reports it; an
        // empty range at line 2's start is on line 2.
        decorate(&mut st, vec![line((1, 0), (2, 0)), line((2, 0), (2, 0))]);
        let lines = |l: usize| {
            st.row_content(st.display.line_row(l), None)
                .line_decorations
        };
        assert!(lines(0).is_empty());
        assert_eq!(lines(1), vec![0]);
        assert_eq!(lines(2), vec![1]);
        // Its gutter marks agree: line 1 alone.
        assert_eq!(gutter_places(&st, 1), vec![(0, GutterPlace::Row)]);
        assert_eq!(gutter_places(&st, 2), vec![(1, GutterPlace::Row)]);
    }

    fn marked(from: (u32, u32), to: (u32, u32)) -> EditorDecoration {
        EditorDecoration {
            range: crate::editor::EditorRange::new(
                EditorPosition::new(from.0, from.1),
                EditorPosition::new(to.0, to.1),
            ),
            gutter: Some(Default::default()),
            overview_ruler: Some(Default::default()),
            ..Default::default()
        }
    }

    /// A boundary mark (`placement: "before"`) at `at`.
    fn boundary(at: (u32, u32)) -> EditorDecoration {
        let mut d = marked(at, at);
        d.gutter = Some(crate::editor::EditorGutterMark {
            placement: EditorGutterPlacement::Before,
            ..Default::default()
        });
        d
    }

    fn gutter_places(st: &State, line: usize) -> Vec<(usize, GutterPlace)> {
        st.gutter_marks(st.display.line_row(line))
            .into_iter()
            .map(|m| (m.item, m.place))
            .collect()
    }

    #[test]
    fn gutter_marks_cover_lines_and_boundaries() {
        let mut st = state("a\nbb\ncc\ndd\ne");
        assert!(!st.has_gutter_marks());
        decorate(
            &mut st,
            vec![
                // Lines 1 and 2: ending at line 3's start leaves it out.
                marked((1, 0), (3, 0)),
                // Deleted lines before line 3.
                boundary((3, 0)),
                // A boundary after the last line, which has no line break.
                boundary((4, 1)),
                // Decorations without a gutter mark are not the strip's.
                decoration(0, 0, 1),
                // An empty range covers its line, as `lineClass` does.
                marked((0, 1), (0, 1)),
            ],
        );
        assert!(st.has_gutter_marks());
        assert_eq!(gutter_places(&st, 0), vec![(4, GutterPlace::Row)]);
        assert_eq!(gutter_places(&st, 1), vec![(0, GutterPlace::Row)]);
        assert_eq!(gutter_places(&st, 2), vec![(0, GutterPlace::Row)]);
        assert_eq!(gutter_places(&st, 3), vec![(1, GutterPlace::Top)]);
        assert_eq!(gutter_places(&st, 4), vec![(2, GutterPlace::Bottom)]);
        // Text typed at a boundary goes after it.
        let at = st.buffer.line_start(3);
        insert(&mut st, at, "x\n");
        assert_eq!(gutter_places(&st, 3), vec![(1, GutterPlace::Top)]);
    }

    #[test]
    fn gutter_marks_in_a_fold_mark_its_row() {
        let mut st = state("a\nb\nc\nd\ne\n");
        decorate(
            &mut st,
            vec![
                marked((2, 0), (2, 1)),
                boundary((3, 0)),
                marked((3, 0), (5, 0)),
            ],
        );
        assert!(st.fold_lines(1, 3));
        // Line 1's row shows lines 1 to 3: every mark starting there.
        assert_eq!(
            gutter_places(&st, 1),
            vec![
                (0, GutterPlace::Row),
                (1, GutterPlace::Row),
                (2, GutterPlace::Row)
            ]
        );
        // The range running past the fold goes on after it.
        assert_eq!(gutter_places(&st, 4), vec![(2, GutterPlace::Row)]);
    }

    #[test]
    fn overview_ruler_marks_take_their_rows() {
        let mut st = state("a\nb\nc\nd\ne\n");
        assert!(!st.has_overview_ruler_marks());
        decorate(
            &mut st,
            vec![marked((1, 0), (3, 0)), marked((4, 0), (4, 0))],
        );
        assert!(st.has_overview_ruler_marks());
        let rows: Vec<_> = st
            .overview_ruler_marks()
            .into_iter()
            .map(|m| m.rows)
            .collect();
        assert_eq!(rows, vec![1..3, 4..5]);
        // Folded, a range takes its fold's row.
        assert!(st.fold_lines(0, 2));
        let rows: Vec<_> = st
            .overview_ruler_marks()
            .into_iter()
            .map(|m| m.rows)
            .collect();
        assert_eq!(rows, vec![0..1, 2..3]);
    }

    fn diagnose(st: &mut State, items: Vec<EditorDiagnostic>) {
        let marks = diagnostics::resolve(&st.buffer, &items, |d| d.range);
        st.set_diagnostics(marks);
    }

    fn tagged_diagnostic(
        from: (u32, u32),
        to: (u32, u32),
        severity: EditorDiagnosticSeverity,
        tags: Vec<EditorDiagnosticTag>,
    ) -> EditorDiagnostic {
        EditorDiagnostic {
            range: crate::editor::EditorRange::new(
                EditorPosition::new(from.0, from.1),
                EditorPosition::new(to.0, to.1),
            ),
            severity,
            tags,
            ..Default::default()
        }
    }

    fn tag_spans(st: &State, line: usize) -> Vec<(String, bool, bool)> {
        st.row_content(st.display.line_row(line), None)
            .spans
            .into_iter()
            .map(|span| (span.text, span.tags.unnecessary, span.tags.deprecated))
            .collect()
    }

    #[test]
    fn tagged_diagnostics_fade_and_strike_their_text() {
        use EditorDiagnosticSeverity::*;
        use EditorDiagnosticTag::*;
        let mut st = state("let unused = old();\nkeep\nfirst\nsecond\nthird\n");
        diagnose(
            &mut st,
            vec![
                tagged_diagnostic((0, 4), (0, 10), Hint, vec![Unnecessary]),
                tagged_diagnostic((0, 13), (0, 16), Warning, vec![Deprecated]),
                // Both tags over one span; an untagged diagnostic cuts
                // nothing.
                tagged_diagnostic((0, 4), (0, 6), Info, vec![Deprecated]),
                tagged_diagnostic((1, 0), (1, 4), Error, vec![]),
                // A long one, from line 2 into line 4.
                tagged_diagnostic((2, 2), (4, 2), Hint, vec![Unnecessary]),
            ],
        );
        assert_eq!(
            tag_spans(&st, 0),
            vec![
                ("let ".to_owned(), false, false),
                ("un".to_owned(), true, true),
                ("used".to_owned(), true, false),
                (" = ".to_owned(), false, false),
                ("old".to_owned(), false, true),
                ("();".to_owned(), false, false),
            ]
        );
        assert_eq!(tag_spans(&st, 1), vec![("keep".to_owned(), false, false)]);
        assert_eq!(tag_spans(&st, 3), vec![("second".to_owned(), true, false)]);
        assert_eq!(
            tag_spans(&st, 4),
            vec![
                ("th".to_owned(), true, false),
                ("ird".to_owned(), false, false)
            ]
        );
        // Carried through an edit above it.
        insert(&mut st, 0, "\n");
        assert_eq!(tag_spans(&st, 4), vec![("second".to_owned(), true, false)]);
        // Tagged hints draw no underline under their text; the others
        // underline it in their severity's color, the most serious on top.
        let severities = |st: &State, line: usize| -> Vec<_> {
            st.row_content(st.display.line_row(line), None)
                .spans
                .into_iter()
                .map(|span| span.tags.severity)
                .collect()
        };
        assert_eq!(
            severities(&st, 1),
            vec![None, Some(Info), None, None, Some(Warning), None]
        );
        assert_eq!(severities(&st, 2), vec![Some(Error)]);
        // Text to underline: no mark of their own.
        assert!(st.diagnostic_rects(0..st.display.row_count()).is_empty());
        // On an empty line, a mark of its own.
        diagnose(
            &mut st,
            vec![tagged_diagnostic((0, 0), (0, 0), Error, vec![])],
        );
        let marks = st.diagnostic_rects(0..st.display.row_count());
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0].1, Error);
    }

    #[test]
    fn font_css_preserves_comma_separated_fallback_stacks() {
        let font = Font {
            family: "SF Mono, Menlo, PingFang SC".into(),
            size: Points(13.0),
            weight: FontWeight::NORMAL,
            line_height: Points(20.0),
        };
        let css = font.css();
        assert_eq!(css, "13px \"SF Mono\", \"Menlo\", \"PingFang SC\"");
        let parsed = nsh_core::canvas::CanvasFont::parse(&css).expect("valid CSS font");
        assert_eq!(parsed.weight, 400);
        assert_eq!(
            nsh_core::font_families(parsed.family.as_deref().unwrap()).collect::<Vec<_>>(),
            vec![
                nsh_core::FamilyName::Named("SF Mono"),
                nsh_core::FamilyName::Named("Menlo"),
                nsh_core::FamilyName::Named("PingFang SC"),
            ]
        );

        let semibold = Font {
            weight: FontWeight::SEMIBOLD,
            ..font
        };
        let semibold_css = semibold.css();
        assert_eq!(
            semibold_css,
            "600 13px \"SF Mono\", \"Menlo\", \"PingFang SC\""
        );
        let parsed_semibold =
            nsh_core::canvas::CanvasFont::parse(&semibold_css).expect("valid semibold CSS font");
        assert_eq!(parsed_semibold.weight, 600);
    }

    /// "due @2026-11-25 ok": the date (bytes 4..15) a label.
    const DUE: &str = "due @2026-11-25 ok\nnext\n";

    fn labeled(line: u32, from: u32, to: u32, label: &'static str) -> EditorDecoration {
        EditorDecoration {
            label: Some(label.into()),
            ..decoration(line, from, to)
        }
    }

    fn row_parts(st: &State, line: usize) -> Vec<(String, Option<usize>)> {
        st.row_content(st.display.line_row(line), None)
            .spans
            .into_iter()
            .map(|span| (span.text, span.label.map(|l| l.item)))
            .collect()
    }

    fn replaced(st: &State) -> Vec<Range<usize>> {
        st.display
            .replaced()
            .iter()
            .map(|m| m.range.clone())
            .collect()
    }

    #[test]
    fn a_label_shows_in_place_of_its_range() {
        let mut st = state(DUE);
        decorate(&mut st, vec![labeled(0, 4, 15, "Tomorrow")]);
        // One span for the range, carrying its text, which is not drawn.
        assert_eq!(
            row_parts(&st, 0),
            vec![
                ("due ".to_owned(), None),
                ("@2026-11-25".to_owned(), Some(0)),
                (" ok".to_owned(), None),
            ]
        );
        assert_eq!(st.display.row_text(&st.buffer, 0).text, "due  ok");
        // One unit as wide as the label in the editor's font (8 points a
        // char) until its box reports its width; an offset inside it is
        // at its start.
        assert_eq!(st.caret_point(4).x, px(32.0));
        assert_eq!(st.caret_point(8).x, px(32.0));
        assert_eq!(st.caret_point(15).x, px(96.0));
        assert_eq!(st.caret_point(16).x, px(104.0));
        // A press is before or after it, by the nearer half.
        assert_eq!(st.offset_at(Pt::new(px(60.0), px(5.0))), 4);
        assert_eq!(st.offset_at(Pt::new(px(70.0), px(5.0))), 15);
        // The width its box was laid out at, once.
        let key = st.label_key(0, None);
        assert!(st.set_label_width(0, key, 80.0));
        assert!(!st.set_label_width(0, key, 80.0));
        assert_eq!(st.caret_point(15).x, px(112.0));
        // The same look elsewhere takes that width at once.
        decorate(
            &mut st,
            vec![labeled(0, 4, 15, "Tomorrow"), labeled(1, 0, 4, "Tomorrow")],
        );
        assert_eq!(st.caret_point(st.buffer.line_end(1)).x, px(80.0));
        // Search, copies and undo read the text: the buffer is untouched.
        assert_eq!(st.buffer.slice(0..18), "due @2026-11-25 ok");
        st.set_search(Some(EditorSearch::new("2026")));
        assert_eq!(st.matches, vec![5..9]);
    }

    /// Boxes of one look laid out a little apart (each in its own row)
    /// report their widths again whenever they are laid out: the rows
    /// settle after one change per box, each range going by its own box.
    #[test]
    fn label_boxes_of_one_look_that_disagree_settle() {
        let mut st = state("- a\n  - b\n    - c\n");
        let items = || {
            vec![
                labeled(0, 0, 2, "•"),
                labeled(1, 2, 4, "•"),
                labeled(2, 4, 6, "◦"),
            ]
        };
        decorate(&mut st, items());
        let (line1, line2) = (st.buffer.line_start(1), st.buffer.line_start(2));
        // The label's text in the editor's font (8 points) until a box
        // reports.
        assert_eq!(st.caret_point(2).x, px(8.0));
        let key = st.label_key(0, None);
        assert_eq!(key, st.label_key(1, None));
        let mut relaid = 0;
        for _ in 0..10 {
            relaid += usize::from(st.set_label_width(0, key, 6.0));
            relaid += usize::from(st.set_label_width(1, key, 6.5));
        }
        assert_eq!(relaid, 2, "one change per box");
        // Each range goes by its own box.
        assert_eq!(st.caret_point(2).x, px(6.0));
        assert_eq!(st.caret_point(line1 + 4).x, px(16.0 + 6.5));
        // Another look is not theirs.
        assert_eq!(st.caret_point(line2 + 6).x, px(32.0 + 8.0));
        // The app giving the same decorations again keeps the widths.
        decorate(&mut st, items());
        assert_eq!(st.caret_point(2).x, px(6.0));
        assert_eq!(st.caret_point(line1 + 4).x, px(16.0 + 6.5));
        assert!(!st.set_label_width(0, key, 6.0));
        assert!(!st.set_label_width(1, key, 6.5));
        // A report for a decoration of another look is not this one's.
        assert!(!st.set_label_width(2, key, 30.0));
        assert_eq!(st.caret_point(line2 + 6).x, px(32.0 + 8.0));
    }

    #[test]
    fn a_selection_touching_a_label_shows_its_text_while_focused() {
        let mut st = state(DUE);
        decorate(&mut st, vec![labeled(0, 4, 15, "Tomorrow")]);
        st.selections = Selections::single(Selection::caret(15));
        assert!(!st.sync_labels(), "unfocused, the label stays");
        assert!(st.set_focused(true));
        assert!(replaced(&st).is_empty());
        let text: String = row_parts(&st, 0).into_iter().map(|(t, _)| t).collect();
        assert_eq!(text, "due @2026-11-25 ok");
        assert_eq!(st.caret_point(15).x, px(120.0));
        // At its start, inside it, or a selection over it: still the text.
        for selection in [
            Selection::caret(4),
            Selection::caret(9),
            Selection::new(0, 18),
        ] {
            st.selections = Selections::single(selection);
            assert!(!st.sync_labels());
            assert!(replaced(&st).is_empty());
        }
        // A caret away from it: the label again.
        st.selections = Selections::single(Selection::caret(17));
        assert!(st.sync_labels());
        assert_eq!(replaced(&st), vec![4..15]);
        // Another caret touching it brings the text back.
        st.selections = Selections::new(vec![Selection::caret(17), Selection::caret(4)], 1);
        assert!(st.sync_labels());
        assert!(replaced(&st).is_empty());
        // Losing the focus shows the label.
        assert!(st.set_focused(false));
        assert_eq!(replaced(&st), vec![4..15]);
    }

    #[test]
    fn labels_follow_edits_on_one_line() {
        let mut st = state(DUE);
        decorate(&mut st, vec![labeled(0, 4, 15, "Tomorrow")]);
        st.set_focused(true);
        st.selections = Selections::single(Selection::caret(20));
        insert(&mut st, 0, "x");
        assert_eq!(replaced(&st), vec![5..16]);
        assert_eq!(st.display.row_text(&st.buffer, 0).text, "xdue  ok");
        // A line break inside it: no label, its text shows.
        insert(&mut st, 10, "\n");
        assert!(replaced(&st).is_empty());
        assert_eq!(row_parts(&st, 0), vec![("xdue @2026".to_owned(), None)]);
    }

    #[test]
    fn overlapping_labels_do_not_show_and_empty_labels_insert_inline() {
        let mut st = state(DUE);
        decorate(
            &mut st,
            vec![
                labeled(0, 4, 15, "A"),
                labeled(0, 8, 12, "B"),
                labeled(0, 10, 10, "InsideA"),
                labeled(0, 16, 16, "C"),
                labeled(0, 16, 18, "D"),
                labeled(0, 17, 24, "E"),
            ],
        );
        assert_eq!(replaced(&st), vec![4..15, 16..16, 16..18]);
        let items: Vec<usize> = st.display.replaced().iter().map(|m| m.item.item).collect();
        assert_eq!(items, vec![0, 3, 4]);
    }

    #[test]
    fn label_ending_inside_grapheme_preserves_the_suffix() {
        let mut st = state("e\u{301}");
        decorate(&mut st, vec![labeled(0, 0, 1, "L")]);
        assert_eq!(
            row_parts(&st, 0),
            vec![("e".into(), Some(0)), ("\u{301}".into(), None)]
        );
    }

    #[test]
    fn label_ending_inside_grapheme_keeps_style_cuts_on_char_boundaries() {
        let mut st = state("e\u{301}中");
        let mut accent = decoration(0, 1, 2);
        accent.token = Some(crate::editor::EditorToken::Keyword);
        decorate(&mut st, vec![labeled(0, 0, 1, "L"), accent]);
        assert_eq!(
            row_parts(&st, 0),
            vec![
                ("e".into(), Some(0)),
                ("\u{301}".into(), None),
                ("中".into(), None)
            ]
        );
    }

    #[test]
    fn label_starting_inside_grapheme_wraps_as_one_unit() {
        let mut st = state("e\u{301}x中");
        decorate(&mut st, vec![labeled(0, 1, 3, "L")]);
        st.display.set_wrap_width(Some(px(16.0)));
        st.display.rebuild(&st.buffer);
        assert_eq!(st.display.row(0).range, 0..4);
        assert_eq!(
            row_parts(&st, 0),
            vec![("e".into(), None), ("\u{301}x".into(), Some(0))]
        );
    }

    #[test]
    fn wrapped_labels_preserve_text_at_random_utf16_positions() {
        let pool = [
            "a",
            " x",
            "\tb",
            "中文",
            "🦀",
            "e\u{301}",
            "👩‍💻",
            "\u{301}",
            "🇺🇸",
            "🇯🇵",
            "👨‍👩‍👧‍👦",
        ];
        for seed in 1..=500_u64 {
            let mut bits = seed;
            let mut next = |limit: usize| {
                bits ^= bits << 13;
                bits ^= bits >> 7;
                bits ^= bits << 17;
                bits as usize % limit
            };
            let mut lines = Vec::new();
            let mut items = Vec::new();
            let mut diagnostics = Vec::new();
            for line in 0..3 {
                let text: String = (0..1 + next(20)).map(|_| pool[next(pool.len())]).collect();
                // Pick scalar boundaries, including those inside graphemes.
                let mut columns = vec![0];
                for c in text.chars() {
                    columns.push(columns.last().unwrap() + c.len_utf16() as u32);
                }
                let n = columns.len();
                for _ in 0..3 {
                    let i = next(n - 1);
                    let j = i + 1 + next(n - i - 1);
                    items.push(labeled(line, columns[i], columns[j], "L"));
                    let at = columns[next(n)];
                    items.push(labeled(line, at, at, "hint"));
                }
                let mut range = || {
                    let a = columns[next(n)];
                    let b = columns[next(n)];
                    (a.min(b), a.max(b))
                };
                let (from, to) = range();
                items.push(EditorDecoration {
                    font_size: Some(px(26.0)),
                    ..decoration(line, from, to)
                });
                let (from, to) = range();
                diagnostics.push(tagged_diagnostic(
                    (line, from),
                    (line, to),
                    EditorDiagnosticSeverity::Warning,
                    vec![EditorDiagnosticTag::Deprecated],
                ));
                lines.push(text);
            }
            let text = lines.join("\n");
            let mut st = state(&text);
            decorate(&mut st, items);
            diagnose(&mut st, diagnostics);
            st.display.set_wrap_width(Some(px((1 + next(120)) as f32)));
            st.display.rebuild(&st.buffer);

            let mut labels = st.display.replaced().iter();
            let mut rebuilt = String::new();
            for row in 0..st.display.row_count() {
                let info = st.display.row(row);
                if info.first && row > 0 {
                    rebuilt.push('\n');
                }
                assert_eq!(rebuilt.len(), info.range.start, "seed {seed}");
                for span in st.row_content(row, None).spans {
                    if let Some(label) = span.label {
                        let mark = labels.next().unwrap();
                        assert_eq!(label.item, mark.item.item, "seed {seed}");
                        assert_eq!(rebuilt.len(), mark.range.start, "seed {seed}");
                        assert_eq!(span.text, text[mark.range.clone()], "seed {seed}");
                        rebuilt.push_str(&span.text);
                    } else {
                        // Every tab in the pool is isolated from other whitespace.
                        let mut chars = span.text.chars().peekable();
                        while let Some(c) = chars.next() {
                            if c == ' ' && text.as_bytes()[rebuilt.len()] == b'\t' {
                                while chars.next_if_eq(&' ').is_some() {}
                                rebuilt.push('\t');
                            } else {
                                rebuilt.push(c);
                            }
                        }
                    }
                }
                assert_eq!(rebuilt.len(), info.range.end, "seed {seed}");
            }
            assert!(labels.next().is_none(), "seed {seed}");
            assert_eq!(rebuilt, text, "seed {seed}");

            // Every row boundary is a `Units` boundary, and the cached row
            // widths (and `widest_row`) agree with the measured widths.
            let replaced = st.display.replaced();
            for line in 0..st.buffer.line_count() {
                let start = st.buffer.line_start(line);
                let end = st.buffer.line_end(line);
                let bounds: Vec<usize> = units(&text[start..end], start, replaced, true)
                    .map(|(at, _, _)| start + at)
                    .chain([end])
                    .collect();
                let first = st.display.line_row(line);
                let last = if line + 1 < st.buffer.line_count() {
                    st.display.line_row(line + 1)
                } else {
                    st.display.row_count()
                };
                for row in first..last {
                    let range = st.display.row(row).range.clone();
                    assert!(
                        bounds.contains(&range.start) && bounds.contains(&range.end),
                        "seed {seed}: {range:?} splits a unit of {text:?}"
                    );
                }
            }
            st.display.assert_widths_measured(&st.buffer);
        }
    }

    #[test]
    fn labels_wrap_as_one_unit() {
        let mut st = state("ab @2026-11-25 cd ef");
        decorate(&mut st, vec![labeled(0, 3, 14, "Tomorrow")]);
        // 10 chars a row: "ab " (24) and the label (64) fit in 88 points.
        st.display.set_wrap_width(Some(px(100.0)));
        st.display.rebuild(&st.buffer);
        let rows: Vec<Range<usize>> = (0..st.display.row_count())
            .map(|r| st.display.row(r).range.clone())
            .collect();
        assert_eq!(rows, vec![0..15, 15..20]);
        // Its text shown, it wraps as text does.
        st.set_focused(true);
        st.selections = Selections::single(Selection::caret(5));
        assert!(st.sync_labels());
        let rows: Vec<Range<usize>> = (0..st.display.row_count())
            .map(|r| st.display.row(r).range.clone())
            .collect();
        assert_eq!(rows, vec![0..3, 3..15, 15..20]);
    }

    #[test]
    fn a_composition_goes_before_a_label_or_shows_its_text() {
        let mut st = state("ab @x cd");
        decorate(&mut st, vec![labeled(0, 3, 5, "Tomorrow")]);
        st.set_focused(true);
        let composed = |st: &mut State, at: usize| {
            st.selections = Selections::single(Selection::caret(at));
            st.sync_labels();
            st.composition = Some("ni".to_owned());
            let spans = st
                .row_content(0, st.composing().as_ref())
                .spans
                .into_iter()
                .map(|s| (s.text, s.label.map(|l| l.item), s.composition))
                .collect::<Vec<_>>();
            st.composition = None;
            spans
        };
        let plain = |text: &str| (text.to_owned(), None, false);
        let ni = ("ni".to_owned(), None, true);
        // Before the label: the label moves aside with the text after the
        // caret.
        assert_eq!(
            composed(&mut st, 1),
            vec![
                plain("a"),
                ni.clone(),
                plain("b "),
                ("@x".to_owned(), Some(0), false),
                plain(" cd")
            ]
        );
        // At the label's start (or end): the caret touches it, so its text
        // shows, the composition in it as in any text.
        assert_eq!(
            composed(&mut st, 3),
            vec![plain("ab "), ni.clone(), plain("@x cd")]
        );
        assert_eq!(composed(&mut st, 5), vec![plain("ab @x"), ni, plain(" cd")]);
    }

    #[test]
    fn a_label_in_a_font_run_takes_its_font() {
        let mut st = state("# Due @x ok\nnext\n");
        let heading = EditorDecoration {
            font_size: Some(px(26.0)),
            ..decoration(0, 0, 11)
        };
        decorate(&mut st, vec![heading, labeled(0, 6, 8, "Tomorrow")]);
        let big = SpanFont {
            family: "monospace".into(),
            size: px(26.0),
            weight: FontWeight::NORMAL,
        };
        // One unit in the heading's font (16 points a char) until its box
        // reports its width; the row as tall as the heading's.
        assert_eq!(st.caret_point(6).x, px(96.0));
        assert_eq!(st.caret_point(8).x, px(96.0 + 128.0));
        assert_eq!(st.display.row_height(0), px(40.0));
        assert_eq!(st.display.row_top(1), px(40.0));
        // The label is one span in that font: the run does not cut it.
        let spans: Vec<(String, Option<usize>, Option<SpanFont>)> = st
            .row_content(0, None)
            .spans
            .into_iter()
            .map(|s| (s.text, s.label.map(|l| l.item), s.font))
            .collect();
        assert_eq!(
            spans,
            vec![
                ("# Due ".to_owned(), None, Some(big.clone())),
                ("@x".to_owned(), Some(1), Some(big.clone())),
                (" ok".to_owned(), None, Some(big.clone())),
            ]
        );
        // Its width is kept by its look and font.
        assert!(!st.set_label_width(1, st.label_key(1, None), 100.0));
        assert!(st.set_label_width(1, st.label_key(1, Some(&big)), 100.0));
        assert_eq!(st.caret_point(8).x, px(196.0));
        // Touched, its text shows in the heading's font.
        st.set_focused(true);
        st.selections = Selections::single(Selection::caret(7));
        assert!(st.sync_labels());
        assert_eq!(st.caret_point(8).x, px(128.0));
    }

    #[test]
    fn decorations_set_fonts_and_rows_grow_with_their_sizes() {
        let mut st = state("# Title\nuse `code` here\nend\n");
        let heading = EditorDecoration {
            font_size: Some(px(26.0)),
            ..decoration(0, 0, 7)
        };
        let code = EditorDecoration {
            font_family: Some("Menlo".into()),
            ..decoration(1, 4, 10)
        };
        decorate(&mut st, vec![heading, code]);
        // Twice the editor's 13 points: a row twice its 20.
        assert_eq!(st.display.row_height(0), px(40.0));
        assert_eq!(st.display.row_height(1), px(20.0));
        let line1 = st.buffer.line_start(1);
        assert_eq!(st.caret_box(line1), (Pt::new(px(0.0), px(40.0)), px(20.0)));
        assert_eq!(st.content_size().height, px(100.0));
        // The heading is measured at its size: 16 points a char.
        assert_eq!(st.caret_point(7).x, px(112.0));
        assert_eq!(st.offset_at(Pt::new(px(17.0), px(35.0))), 1);
        assert_eq!(st.offset_at(Pt::new(px(0.0), px(45.0))), line1);
        // Its row's text is drawn at the app's size, as tall as the row.
        let content = st.row_content(0, None);
        let big = Some(SpanFont {
            family: "monospace".into(),
            size: px(26.0),
            weight: FontWeight::NORMAL,
        });
        assert_eq!(content.spans.len(), 1);
        assert_eq!(content.spans[0].font, big);
        assert_eq!(content.line_height, Some(px(40.0)));
        // The code is a span in its family.
        let fonts: Vec<(String, Option<SpanFont>)> = st
            .row_content(1, None)
            .spans
            .into_iter()
            .map(|s| (s.text, s.font))
            .collect();
        let menlo = Some(SpanFont {
            family: "Menlo".into(),
            size: px(13.0),
            weight: FontWeight::NORMAL,
        });
        assert_eq!(
            fonts,
            vec![
                ("use ".to_owned(), None),
                ("`code`".to_owned(), menlo),
                (" here".to_owned(), None),
            ]
        );
        assert_eq!(st.row_content(1, None).line_height, None);

        // Typing in the heading: it stays large, the rows below in place.
        insert(&mut st, 2, "X");
        assert_eq!(st.caret_point(8).x, px(128.0));
        assert_eq!(st.display.row_top(2), px(60.0));
        // A line above it moves it down a line.
        insert(&mut st, 0, "intro\n");
        assert_eq!(st.display.row_top(1), px(20.0));
        assert_eq!(st.display.row_height(1), px(40.0));
        assert_eq!(st.display.row_top(2), px(60.0));

        // Without them every row is a line tall again.
        decorate(&mut st, vec![]);
        assert_eq!(st.display.row_top(2), px(40.0));
        assert_eq!(st.row_content(1, None).line_height, None);
    }

    #[test]
    fn the_innermost_decoration_sets_each_part_of_the_font() {
        let mut st = state("aaaaaaaaaa\n");
        let outer = EditorDecoration {
            font_family: Some("Georgia".into()),
            font_size: Some(px(26.0)),
            ..decoration(0, 0, 10)
        };
        let inner = EditorDecoration {
            font_family: Some("Menlo".into()),
            ..decoration(0, 2, 4)
        };
        // Not a size: the outer one's stays.
        let invalid = EditorDecoration {
            font_size: Some(px(-1.0)),
            ..decoration(0, 3, 4)
        };
        decorate(&mut st, vec![inner, outer, invalid]);
        let fonts: Vec<(String, Option<SpanFont>)> = st
            .row_content(0, None)
            .spans
            .into_iter()
            .map(|s| (s.text, s.font))
            .collect();
        let font = |family: &'static str| {
            Some(SpanFont {
                family: family.into(),
                size: px(26.0),
                weight: FontWeight::NORMAL,
            })
        };
        assert_eq!(
            fonts,
            vec![
                ("aa".to_owned(), font("Georgia")),
                ("aa".to_owned(), font("Menlo")),
                ("aaaaaa".to_owned(), font("Georgia")),
            ]
        );
        assert_eq!(st.display.row_height(0), px(40.0));
    }

    #[test]
    fn a_decorations_size_grows_with_the_users_text_size() {
        let mut st = state("ab\n");
        // The editor's font as drawn at a text size of 2.
        st.font = Font {
            family: "monospace".into(),
            size: px(26.0),
            weight: FontWeight::NORMAL,
            line_height: px(40.0),
        };
        st.font_scale = 2.0;
        st.relayout();
        decorate(
            &mut st,
            vec![EditorDecoration {
                font_size: Some(px(26.0)),
                ..decoration(0, 0, 2)
            }],
        );
        // Drawn at 52 points in an 80 point row; the view gives the core
        // the app's values, which it grows.
        assert_eq!(st.display.row_height(0), px(80.0));
        let content = st.row_content(0, None);
        assert_eq!(content.line_height, Some(px(40.0)));
        assert_eq!(
            content.spans[0].font,
            Some(SpanFont {
                family: "monospace".into(),
                size: px(26.0),
                weight: FontWeight::NORMAL,
            })
        );
    }

    #[test]
    fn decorations_set_font_weight_for_measurement_labels_and_composition() {
        let mut st = state("ab @x end\n");
        st.set_measure_font(Rc::new(|font: &Font| {
            let per_char = if font.weight.0 >= 700 {
                16.0
            } else if font.weight.0 >= 600 {
                12.0
            } else {
                8.0
            };
            Rc::new(move |text: &str| px(text.chars().count() as f32 * per_char))
        }));
        let semibold = EditorDecoration {
            font_weight: Some(FontWeight::SEMIBOLD),
            ..decoration(0, 0, 9)
        };
        decorate(&mut st, vec![semibold, labeled(0, 3, 5, "Tag")]);

        // Measured at 12pt/char instead of base 8pt/char, without growing rows.
        assert_eq!(st.display.row_height(0), px(20.0));
        assert_eq!(st.display.row_top(1), px(20.0));
        assert_eq!(st.row_content(0, None).line_height, None);
        assert_eq!(st.caret_point(3).x, px(36.0));
        assert_eq!(st.caret_point(9).x, px(120.0));
        st.selections = Selections::single(Selection {
            anchor: 0,
            head: 9,
            ..Selection::caret(9)
        });
        assert_eq!(st.selection_rects(0..1)[0].size.width, px(120.0));
        assert_eq!(st.offset_at(Pt::new(px(118.0), px(10.0))), 9);

        let span_font = SpanFont {
            family: "monospace".into(),
            size: px(13.0),
            weight: FontWeight::SEMIBOLD,
        };
        assert_eq!(st.label_font(3), Some(span_font.clone()));
        let normal_font = SpanFont {
            weight: FontWeight::NORMAL,
            ..span_font.clone()
        };
        assert_ne!(
            st.label_key(1, Some(&span_font)),
            st.label_key(1, Some(&normal_font))
        );
        let spans = st.row_content(0, None).spans;
        assert_eq!(spans[0].font, Some(span_font.clone()));

        // Composition inside a semibold run takes that weight.
        st.selections = Selections::single(Selection::caret(1));
        st.composition = Some("ni".to_owned());
        assert_eq!(st.composing().map(|c| c.width), Some(px(24.0)));
        assert_eq!(
            st.row_content(0, st.composing().as_ref()).spans[1].font,
            Some(span_font)
        );
    }

    #[test]
    fn the_innermost_decoration_sets_font_weight_independently() {
        let mut st = state("aaaaaaaaaa\n");
        let outer = EditorDecoration {
            font_size: Some(px(26.0)),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..decoration(0, 0, 10)
        };
        let inner_family = EditorDecoration {
            font_family: Some("Menlo".into()),
            ..decoration(0, 2, 4)
        };
        let inner_normal = EditorDecoration {
            font_weight: Some(FontWeight::NORMAL),
            ..decoration(0, 4, 6)
        };
        // Invalid weights are ignored, keeping the outer weight.
        let invalid_zero = EditorDecoration {
            font_weight: Some(FontWeight(0)),
            ..decoration(0, 6, 8)
        };
        let invalid_high = EditorDecoration {
            font_weight: Some(FontWeight(1000)),
            ..decoration(0, 8, 10)
        };
        decorate(
            &mut st,
            vec![
                outer,
                inner_family,
                inner_normal,
                invalid_zero,
                invalid_high,
            ],
        );
        let fonts: Vec<(String, Option<SpanFont>)> = st
            .row_content(0, None)
            .spans
            .into_iter()
            .map(|s| (s.text, s.font))
            .collect();
        let sf = |family: &'static str, weight: FontWeight| {
            Some(SpanFont {
                family: family.into(),
                size: px(26.0),
                weight,
            })
        };
        assert_eq!(
            fonts,
            vec![
                ("aa".to_owned(), sf("monospace", FontWeight::SEMIBOLD)),
                ("aa".to_owned(), sf("Menlo", FontWeight::SEMIBOLD)),
                ("aa".to_owned(), sf("monospace", FontWeight::NORMAL)),
                ("aaaa".to_owned(), sf("monospace", FontWeight::SEMIBOLD)),
            ]
        );
    }

    // Blocks.

    fn block(id: &'static str, line: u32, height: f32) -> EditorBlock {
        EditorBlock::new(id, line, px(height))
    }

    /// "ab\ncd\nef" with a block 50 tall below line 0.
    fn blocked() -> State {
        let mut st = state("ab\ncd\nef");
        assert!(st.set_blocks(vec![block("fig", 0, 50.0)]));
        st
    }

    fn run(st: &mut State, command: crate::editor::commands::Command) {
        st.editing(10, |e| e.run(command));
    }

    #[test]
    fn carets_and_selections_pass_a_block_by() {
        use crate::editor::commands::Command;

        let mut st = blocked();
        // Down from line 0 lands on line 1, below the block, as across no
        // row; its caret is a row tall.
        st.selections = Selections::single(Selection::caret(1));
        run(&mut st, Command::Down { select: false });
        assert_eq!(st.primary_head(), 4);
        assert_eq!(st.caret_box(4), (Pt::new(px(8.0), px(70.0)), px(20.0)));
        run(&mut st, Command::Up { select: false });
        assert_eq!(st.primary_head(), 1);
        // A selection across it marks the rows' text only, and copies the
        // text alone.
        st.selections = Selections::single(Selection::new(0, 5));
        let rects = st.selection_rects(0..3);
        assert_eq!(rects.len(), 2);
        assert_eq!(
            (rects[0].origin.y, rects[0].size.height),
            (px(0.0), px(20.0))
        );
        assert_eq!(
            (rects[1].origin.y, rects[1].size.height),
            (px(70.0), px(20.0))
        );
        assert_eq!(st.editing(10, |e| e.copy()), ("ab\ncd".to_owned(), false));
        // The rows' box holds the block's room.
        assert_eq!(st.content_size().height, px(110.0));
        // A press in the room is the block's: the state's rows say no
        // row's text is there.
        assert!(st.display.in_block_room(px(40.0)));
    }

    #[test]
    fn a_lines_top_is_its_first_rows_text_past_the_blocks_above_it() {
        let mut st = state("a\nb\nc\nd");
        assert!(st.set_blocks(vec![EditorBlock::above("x", 2, px(30.0))]));
        assert_eq!(st.top_line_y(1), px(20.0));
        assert_eq!(st.top_line_y(2), px(70.0));
        // A line a fold hides is at its fold's first row.
        assert!(st.set_folds(vec![FoldRange { start: 0, end: 1 }]));
        assert_eq!(st.top_line_y(1), st.top_line_y(0));
        assert_eq!(st.top_line_y(0), px(0.0));
        // Past the last line: the last.
        assert_eq!(st.top_line_y(99), st.top_line_y(3));
    }

    #[test]
    fn a_press_in_a_blocks_room_lands_on_the_row_beside_it() {
        // Line 0 wraps into two rows, with a block 10 tall above it and one
        // 30 tall below it.
        let mut st = state("aaaa bbbb cccc\nxy");
        st.display.set_wrap_width(Some(px(80.0)));
        st.relayout();
        assert!(st.set_blocks(vec![
            EditorBlock::above("top", 0, px(10.0)),
            EditorBlock::below("under", 0, px(30.0)),
        ]));
        assert_eq!(st.display.row_top(0), px(10.0));
        assert_eq!(st.display.row_top(1), px(30.0));
        assert_eq!(st.display.row_top(2), px(80.0));
        // Above the line: on its first row, at the pointer's x (two
        // characters in), as a GPUI Kit spacer's row is.
        assert!(st.display.in_block_room(px(5.0)));
        assert_eq!(st.offset_at(Pt::new(px(17.0), px(5.0))), 2);
        // Below it: on its last row, at the pointer's x.
        assert!(st.display.in_block_room(px(60.0)));
        let last = st.display.row(1).range.start;
        assert_eq!(st.offset_at(Pt::new(px(17.0), px(60.0))), last + 2);
        // Past the last row's end: that row's end, not the next line's.
        assert_eq!(
            st.offset_at(Pt::new(px(300.0), px(60.0))),
            st.buffer.line_end(0)
        );
    }

    #[test]
    fn a_page_moves_by_the_viewports_height_blocks_counted() {
        use crate::editor::commands::Command;

        let mut st = state("a\nb\nc\nd\ne\nf");
        assert!(st.set_blocks(vec![block("fig", 0, 50.0)]));
        // A viewport 80 tall pages by 60: from line 0 (its text at 0)
        // into the block's room, so to line 1, the row after it.
        let page = st.page_rows(px(80.0));
        assert_eq!(page, 3);
        st.selections = Selections::single(Selection::caret(0));
        st.editing(page, |e| e.run(Command::PageDown { select: false }));
        assert_eq!(st.primary_head(), 2);
        // From line 1 (at 70) to 130: line 4.
        st.editing(page, |e| e.run(Command::PageDown { select: false }));
        assert_eq!(st.primary_head(), 8);
        // And up by the same height, selecting: from 130 to 70, line 1.
        st.editing(page, |e| e.run(Command::PageUp { select: true }));
        assert_eq!(st.selections.primary().range(), 2..8);
    }

    #[test]
    fn a_page_measures_its_step_from_the_collapsed_selection_edge() {
        use crate::editor::commands::Command;

        let mut st = state("aaaa\nbbbb\ncccc\ndddd\neeee\nffff");
        assert!(st.set_blocks(vec![block("fig", 0, 50.0)]));
        let page = st.page_rows(px(80.0));
        assert_eq!(page, 3);

        st.selections = Selections::single(Selection::new(6, 22));
        st.editing(page, |e| e.run(Command::PageUp { select: false }));
        assert_eq!(
            st.selections.primary(),
            Selection {
                anchor: 1,
                head: 1,
                goal: Some(px(8.0)),
            }
        );

        st.selections = Selections::single(Selection::new(22, 6));
        st.editing(page, |e| e.run(Command::PageDown { select: false }));
        assert_eq!(
            st.selections.primary(),
            Selection {
                anchor: 29,
                head: 29,
                goal: Some(px(16.0)),
            }
        );
    }

    #[test]
    fn the_blocks_in_view_are_the_apps_with_their_places() {
        let mut st = state("ab\ncd\nef");
        let mut above = block("above", 2, 30.0);
        above.placement = EditorBlockPlacement::Above;
        // The second "fig" is left out: one block per id.
        assert!(st.set_blocks(vec![
            block("fig", 0, 50.0),
            above.clone(),
            block("fig", 1, 10.0),
        ]));
        let shown = st.shown_blocks(0..3);
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0].block, block("fig", 0, 50.0));
        assert_eq!((shown[0].top, shown[0].height), (px(20.0), px(50.0)));
        assert_eq!(shown[1].block, above);
        assert_eq!((shown[1].top, shown[1].height), (px(90.0), px(30.0)));
        // Rows out of view: none.
        assert!(st.shown_blocks(1..2).is_empty());
        // The same blocks again change nothing.
        assert!(!st.set_blocks(vec![block("fig", 0, 50.0), above]));
    }

    #[test]
    fn blocks_follow_their_lines_through_the_states_edits() {
        let mut st = blocked();
        // A line typed above line 0 moves the block and the rows below.
        insert(&mut st, 0, "new\n");
        assert_eq!(st.display.blocks_in(0..4)[0].top, px(40.0));
        assert_eq!(st.caret_box(st.buffer.line_start(2)).0.y, px(90.0));
        // The block shows what the app gave, whatever line it moved to.
        assert_eq!(st.shown_blocks(0..4)[0].block, block("fig", 0, 50.0));
        // The app's blocks again: back on the line they name.
        assert!(st.set_blocks(vec![block("fig", 0, 50.0)]));
        assert_eq!(st.display.blocks_in(0..4)[0].top, px(20.0));
    }

    #[test]
    fn indent_guides_stop_at_a_block() {
        let mut st = state("a {\n    b\n    c\n}");
        // Below "    b": the guide of lines 1 and 2 goes around it.
        st.set_blocks(vec![block("fig", 1, 30.0)]);
        let guides = st.indent_guides(0..4);
        assert_eq!(guides, vec![(px(0.0), 1..2), (px(0.0), 2..3)]);
    }

    #[test]
    fn a_fold_hides_its_lines_blocks() {
        let mut st = state("a {\n    b\n    c\n}\nd");
        st.set_blocks(vec![block("in", 1, 30.0), block("after", 3, 40.0)]);
        assert_eq!(st.content_size().height, px(170.0));
        assert!(st.set_fold(0, Some(true)));
        let shown = st.shown_blocks(0..st.display.row_count());
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].block.id.as_ref(), "after");
        assert_eq!(st.content_size().height, px(100.0));
    }

    #[test]
    fn rows_content_height_never_measures_widths() {
        use std::cell::Cell;

        let calls = Rc::new(Cell::new(0usize));
        let counted = calls.clone();
        let font = Font {
            family: "monospace".into(),
            size: px(13.0),
            weight: FontWeight::NORMAL,
            line_height: px(20.0),
        };
        let measure: Rc<dyn Fn(&str) -> Points> = Rc::new(move |text: &str| {
            counted.set(counted.get() + 1);
            px(text.chars().count() as f32 * 8.0)
        });
        let mut st = State::new(
            "fn main() {\n    let x = 1;\n}\n",
            &crate::editor::language::PLAIN_TEXT,
            EditOptions::default(),
            font,
            measure,
        );
        assert_eq!(calls.get(), 0);
        assert_eq!(super::super::view::rows_content_height(&st), px(80.0));
        assert_eq!(
            calls.get(),
            0,
            "rows_content_height must not call widest_row"
        );
        insert(&mut st, 0, "x");
        assert_eq!(super::super::view::rows_content_height(&st), px(80.0));
        assert_eq!(
            calls.get(),
            0,
            "rows_content_height after edit must not measure"
        );
    }

    #[test]
    fn gutter_and_local_fold_commands_do_not_scan_the_whole_file() {
        let mut st = state(TEXT);
        assert!(st.fold_candidates.is_none());

        // Gutter rendering and fold_hit checks use O(1) local lookahead.
        for row in 0..st.display.row_count() {
            let g = st.gutter_row(row);
            assert_eq!(st.row_has_fold(row), g.fold.is_some());
        }
        assert!(st.fold_candidates.is_none());
        assert_eq!(st.gutter_row(0).fold, Some(false));
        assert_eq!(st.gutter_row(1).fold, Some(false));
        assert_eq!(st.gutter_row(2).fold, None);

        // Toggling, recursive fold/unfold, and fold_at stay local too.
        assert_eq!(st.fold_at(0), Some(FoldRange { start: 0, end: 4 }));
        assert!(st.set_fold(1, Some(true)));
        assert_eq!(st.gutter_row(st.display.line_row(1)).fold, Some(true));
        assert!(st.fold_candidates.is_none());
        assert!(st.fold_recursive(0));
        assert_eq!(pairs(st.folded()), vec![(0, 4), (1, 2)]);
        assert!(st.fold_candidates.is_none());
        assert!(st.unfold_recursive(0));
        assert!(st.folded().is_empty());
        assert!(st.fold_candidates.is_none());

        // After an edit, gutter rendering still never populates fold_candidates.
        insert(&mut st, 0, "// ");
        for row in 0..st.display.row_count() {
            let _ = st.gutter_row(row);
        }
        assert!(st.fold_candidates.is_none());
    }

    type LineTokens = (usize, Vec<(Range<usize>, crate::editor::EditorToken)>);

    fn set_line_tokens(st: &mut State, lines: Vec<LineTokens>) {
        use std::time::Duration;

        use crate::editor::{EditorHighlighter, EditorText, EditorTextEdit, EditorTokens};

        struct FixedHighlighter {
            lines: Vec<LineTokens>,
            done: bool,
        }

        impl EditorHighlighter for FixedHighlighter {
            fn edited(&mut self, _: &EditorTextEdit) {}
            fn highlight(
                &mut self,
                _: &EditorText,
                _: usize,
                _: Duration,
                tokens: &mut EditorTokens,
            ) -> bool {
                if !self.done {
                    for (line, spans) in &self.lines {
                        tokens.line(*line, spans.iter().cloned());
                    }
                    self.done = true;
                }
                true
            }
            fn frontier(&self) -> usize {
                if self.done { usize::MAX } else { 0 }
            }
        }

        let last_line = st.buffer.line_count().saturating_sub(1);
        let syntax = Syntax::App(Rc::new(move || {
            Box::new(FixedHighlighter {
                lines: lines.clone(),
                done: false,
            })
        }));
        let mut h = Highlighter::with(&syntax).expect("app highlighter");
        h.highlight(st.buffer.rope(), last_line, Duration::from_secs(10));
        st.syntax = syntax;
        st.highlighter = Some(h);
        st.highlighting = true;
    }

    #[test]
    fn row_content_handles_unsorted_marked_range_diagnostics_on_combining_grapheme() {
        use EditorDiagnosticSeverity::*;
        use EditorDiagnosticTag::*;

        // "e\u{301}" has byte length 3 (char boundaries 0, 1, 3; UTF-16 cols 0, 1, 2).
        // D1 covers bytes 1..3; D2 is empty at line end (3..3), so `marked_range`
        // expands D2 backwards via `prev_grapheme` to 0..3 -> unsorted starts [1, 0].
        let mut st = state("e\u{301}\n");
        diagnose(
            &mut st,
            vec![
                tagged_diagnostic((0, 1), (0, 2), Warning, vec![Deprecated]),
                tagged_diagnostic((0, 2), (0, 2), Error, vec![Unnecessary]),
            ],
        );
        let got: Vec<(String, SpanTags)> = st
            .row_content(0, None)
            .spans
            .into_iter()
            .map(|s| (s.text, s.tags))
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    "e".to_owned(),
                    SpanTags {
                        severity: Some(Error),
                        unnecessary: true,
                        deprecated: false,
                    }
                ),
                (
                    "\u{301}".to_owned(),
                    SpanTags {
                        severity: Some(Error),
                        unnecessary: true,
                        deprecated: true,
                    }
                ),
            ]
        );
    }

    #[test]
    fn row_content_preserves_nested_and_equal_start_decoration_token_precedence_and_duplicates() {
        use crate::editor::EditorToken;

        let mut st = state("abcdefgh\n");
        set_line_tokens(&mut st, vec![(0, vec![(0..8, EditorToken::Number)])]);
        let items = vec![
            // Item 0: shorter range at start 0
            EditorDecoration {
                token: Some(EditorToken::Comment),
                ..decoration(0, 0, 2)
            },
            // Item 1: longer range at equal start 0 (sorts after 0..2, so wins reverse tie-break)
            EditorDecoration {
                token: Some(EditorToken::Keyword),
                ..decoration(0, 0, 6)
            },
            // Item 2: nested token starting later (wins over 2..4)
            EditorDecoration {
                token: Some(EditorToken::String),
                ..decoration(0, 2, 4)
            },
            // Item 3: class-only decoration referenced twice to verify duplicate item preservation
            EditorDecoration {
                class: Some("hl".into()),
                ..decoration(0, 2, 5)
            },
        ];
        let mut marks = vec![
            Mark {
                range: 0..2,
                item: 0,
            },
            Mark {
                range: 0..6,
                item: 1,
            },
            Mark {
                range: 2..4,
                item: 2,
            },
            Mark {
                range: 2..5,
                item: 3,
            },
            Mark {
                range: 3..4,
                item: 3,
            },
        ];
        marks.sort_by_key(|m| (m.range.start, m.range.end));
        st.set_decorations(marks, items);

        let got: Vec<(String, Option<Token>, Vec<usize>)> = st
            .row_content(0, None)
            .spans
            .into_iter()
            .map(|s| (s.text, s.token, s.decorations))
            .collect();
        assert_eq!(
            got,
            vec![
                ("ab".to_owned(), Some(Token::Keyword), vec![0, 1]),
                ("c".to_owned(), Some(Token::String), vec![1, 2, 3]),
                ("d".to_owned(), Some(Token::String), vec![1, 2, 3, 3]),
                ("e".to_owned(), Some(Token::Keyword), vec![1, 3]),
                ("f".to_owned(), Some(Token::Keyword), vec![1]),
                ("gh".to_owned(), Some(Token::Number), vec![]),
            ]
        );
    }

    #[test]
    fn row_content_preserves_interleaved_inline_and_replacing_labels_across_cuts() {
        let mut st = state("ab@1234cd@56ef\n");
        let items = vec![
            labeled(0, 2, 2, "I0"),
            labeled(0, 2, 2, "I1"),
            labeled(0, 2, 7, "R0"),
            // Interior styling decoration creates cuts inside replacing label 2..7.
            EditorDecoration {
                class: Some("inner".into()),
                ..decoration(0, 3, 5)
            },
            labeled(0, 7, 7, "I2"),
            labeled(0, 7, 12, "R1"),
            // Styling decoration across the whole line creates cuts inside R1 too.
            EditorDecoration {
                class: Some("outer".into()),
                ..decoration(0, 0, 14)
            },
            // Trailing inline label at line end.
            labeled(0, 14, 14, "END"),
        ];
        decorate(&mut st, items);

        let got: Vec<(String, Option<usize>, Vec<usize>)> = st
            .row_content(0, None)
            .spans
            .into_iter()
            .map(|s| (s.text, s.label.map(|l| l.item), s.decorations))
            .collect();
        assert_eq!(
            got,
            vec![
                ("ab".to_owned(), None, vec![6]),
                (String::new(), Some(0), vec![]),
                (String::new(), Some(1), vec![]),
                ("@1234".to_owned(), Some(2), vec![]),
                (String::new(), Some(4), vec![]),
                ("cd@56".to_owned(), Some(5), vec![]),
                ("ef".to_owned(), None, vec![6]),
                (String::new(), Some(7), vec![]),
            ]
        );
    }

    #[test]
    fn row_content_wrapped_long_token_line_matches_whole_file_decoration_and_font_runs() {
        use crate::editor::EditorToken;

        // 200 space-separated 4-byte tokens (1000 bytes) + trailing line.
        let mut line0 = String::new();
        let mut line0_tokens = Vec::new();
        let kinds = [
            EditorToken::Keyword,
            EditorToken::Built,
            EditorToken::Title,
            EditorToken::String,
            EditorToken::Number,
        ];
        for i in 0..200 {
            let start = line0.len();
            line0.push_str("abcd");
            line0_tokens.push((start..start + 4, kinds[i % kinds.len()]));
            if i + 1 < 200 {
                line0.push(' ');
            }
        }
        let text = format!("{line0}\ntail\n");
        let mut st = state(&text);
        // 8 points/char -> 80px wraps into many rows, forcing wrap boundaries across tokens.
        st.display.set_wrap_width(Some(px(80.0)));
        st.relayout();
        set_line_tokens(&mut st, vec![(0, line0_tokens)]);
        let line0_rows = st.display.line_row(1);
        assert!(
            line0_rows >= 8,
            "expected many wrapped rows, got {line0_rows}"
        );

        let mid = line0_rows / 2;
        let mid_range = st.display.row(mid).range.clone();
        // Long (> SHORT_LIMIT) whole-file decoration + font run + semantic-token override on `mid`.
        let whole_file = EditorDecoration {
            range: crate::editor::EditorRange::new(
                EditorPosition::new(0, 0),
                EditorPosition::new(1, 4),
            ),
            class: Some("whole".into()),
            ..Default::default()
        };
        let font_run = EditorDecoration {
            font_family: Some("Menlo".into()),
            ..decoration(0, 10, (line0.len() - 10) as u32)
        };
        let override_start = mid_range.start as u32;
        let override_end = (mid_range.start + 3).min(mid_range.end) as u32;
        let sem_override = EditorDecoration {
            token: Some(EditorToken::Comment),
            ..decoration(0, override_start, override_end)
        };
        decorate(&mut st, vec![whole_file, font_run, sem_override]);

        let menlo = SpanFont {
            family: "Menlo".into(),
            size: px(13.0),
            weight: FontWeight::NORMAL,
        };
        // Reassemble all wrapped rows of line 0 and verify exact text + whole-file decoration.
        let mut joined = String::new();
        for r in 0..line0_rows {
            let content = st.row_content(r, None);
            assert!(!content.spans.is_empty());
            for span in &content.spans {
                assert!(
                    span.decorations.contains(&0),
                    "row {r} span missing whole-file decoration: {span:?}"
                );
                joined.push_str(&span.text);
            }
        }
        assert_eq!(joined, line0);

        // Middle wrapped row starts with the semantic-token override and carries the font run.
        let mid_content = st.row_content(mid, None);
        assert_eq!(mid_content.spans[0].token, Some(Token::Comment));
        assert_eq!(mid_content.spans[0].font.as_ref(), Some(&menlo));
        assert!(mid_content.spans[0].decorations.contains(&2));
        // Later span on the same middle row falls back to the row-sliced highlighter token.
        assert!(mid_content.spans.iter().skip(1).any(|s| s.token.is_some()
            && s.token != Some(Token::Comment)
            && s.font.as_ref() == Some(&menlo)));
    }

    #[test]
    fn laying_the_same_text_out_again_keeps_its_tokens() {
        use crate::editor::EditorToken;

        let mut st = state("ab cd\n");
        set_line_tokens(&mut st, vec![(0, vec![(0..2, EditorToken::Keyword)])]);
        st.relayout();
        let tokens = st.highlighter.as_ref().and_then(|h| h.tokens(0));
        assert_eq!(tokens.map(<[_]>::len), Some(1));
    }

    #[test]
    fn row_content_composition_at_row_edges_empty_row_and_clipped_offset() {
        use crate::editor::EditorToken;

        // Line 0 wraps inside a single token spanning 0..16 so row edges sit strictly inside it.
        // Line 1 is empty. Line 2 has a multibyte char for stale mid-char clipping.
        let mut st = state("aaaaaaaaaaaaaaaa\n\na一b\n");
        let line2_start = st.buffer.line_start(2);
        st.display.set_wrap_width(Some(px(64.0)));
        st.relayout();
        set_line_tokens(
            &mut st,
            vec![
                (0, vec![(0..16, EditorToken::String)]),
                (2, vec![(0..5, EditorToken::Keyword)]),
            ],
        );
        assert_eq!(st.display.row(0).range, 0..8);
        assert_eq!(st.display.row(1).range, 8..16);
        let empty_row = st.display.line_row(1);
        assert_eq!(st.display.row(empty_row).range, 17..17);
        let multi_row = st.display.line_row(2);

        // Edge 1: at == row0.end (8) strictly inside straddling token 0..16.
        st.composition = Some("ni".to_owned());
        let at_row0_end = Composing {
            text: "ni".to_owned(),
            at: 8,
            row: 0,
            width: px(16.0),
        };
        let row0_spans = st.row_content(0, Some(&at_row0_end)).spans;
        assert_eq!(row0_spans.len(), 2);
        assert_eq!(row0_spans[1].text, "ni");
        assert!(row0_spans[1].composition);
        assert_eq!(row0_spans[1].token, Some(Token::String));

        // Edge 2: at == row1.start (8) strictly inside straddling token 0..16.
        let at_row1_start = Composing {
            text: "ni".to_owned(),
            at: 8,
            row: 1,
            width: px(16.0),
        };
        let row1_spans = st.row_content(1, Some(&at_row1_start)).spans;
        assert_eq!(row1_spans.len(), 2);
        assert_eq!(row1_spans[0].text, "ni");
        assert!(row1_spans[0].composition);
        assert_eq!(row1_spans[0].token, Some(Token::String));

        // Edge 3: at == token boundary 0 -> strict `inside` is false -> token None.
        let at_token_start = Composing {
            text: "ni".to_owned(),
            at: 0,
            row: 0,
            width: px(16.0),
        };
        assert_eq!(
            st.row_content(0, Some(&at_token_start)).spans[0].token,
            None
        );

        // Empty row with both composition and an inline label.
        decorate(&mut st, vec![labeled(1, 0, 0, "E")]);
        let on_empty = Composing {
            text: "ni".to_owned(),
            at: 17,
            row: empty_row,
            width: px(16.0),
        };
        let empty_spans: Vec<(String, bool, Option<usize>)> = st
            .row_content(empty_row, Some(&on_empty))
            .spans
            .into_iter()
            .map(|s| (s.text, s.composition, s.label.map(|l| l.item)))
            .collect();
        assert_eq!(
            empty_spans,
            vec![
                ("ni".to_owned(), true, None),
                (String::new(), false, Some(0)),
            ]
        );

        // Stale mid-UTF-8-char offset inside "a一b" (byte +2 inside '一') clips down to +1,
        // which is strictly inside token 0..5, without slicing the char.
        let stale_mid_char = Composing {
            text: "da".to_owned(),
            at: line2_start + 2,
            row: multi_row,
            width: px(16.0),
        };
        let clipped: Vec<(String, Option<Token>, bool)> = st
            .row_content(multi_row, Some(&stale_mid_char))
            .spans
            .into_iter()
            .map(|s| (s.text, s.token, s.composition))
            .collect();
        assert_eq!(
            clipped,
            vec![
                ("a".to_owned(), Some(Token::Keyword), false),
                ("da".to_owned(), Some(Token::Keyword), true),
                ("一b".to_owned(), Some(Token::Keyword), false),
            ]
        );
    }

    #[test]
    fn a_very_long_line_draws_its_start_and_keeps_its_text() {
        let line = "const value = compute(1, 2);".repeat(48_571);
        let mut st = state(&format!("{line}\nlast"));
        let drawn = |st: &State| {
            let content = st.row_content(0, None);
            assert!(content.cut);
            content.spans.iter().map(|s| s.text.len()).sum::<usize>()
        };
        assert_eq!(drawn(&st), DRAWN_CHARS);
        assert!(!st.row_content(1, None).cut);
        // Typing at the line's end edits the text; the caret is at the cut.
        let cut = st.caret_point(DRAWN_CHARS);
        st.selections = Selections::single(Selection::caret(line.len()));
        assert_eq!(st.caret_point(line.len()), cut);
        if let Outcome::Edited(changes) = st.editing(10, |e| e.insert("x")) {
            st.changed(&changes);
        }
        assert_eq!(st.buffer.text(), format!("{line}x\nlast"));
        assert_eq!(drawn(&st), DRAWN_CHARS);
        // The whole line is selected, its rectangle up to the cut.
        st.selections = Selections::single(Selection::new(0, line.len() + 1));
        assert_eq!(
            st.buffer.slice(st.selections.primary().range()),
            format!("{line}x")
        );
        let rects = st.selection_rects(0..2);
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0].size.width, cut.x);
        // Every match is found; those past the cut show nowhere.
        st.search = Some(EditorSearch {
            query: "last".into(),
            ..Default::default()
        });
        st.find();
        assert_eq!(st.match_rects(0..2).len(), 1);
        st.search = Some(EditorSearch {
            query: "value".into(),
            ..Default::default()
        });
        st.find();
        assert_eq!(st.matches.len(), MATCH_LIMIT);
        assert_eq!(
            st.match_rects(0..2).len(),
            DRAWN_CHARS / "const value = compute(1, 2);".len()
        );
    }
}
