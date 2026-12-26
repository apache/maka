//! `DiffView`: the changes between two texts (`nsh/base`), as code review
//! tools show them: side by side or one over the other, the words changed
//! within lines highlighted, unchanged lines between changes collapsed
//! into separators that expand, highlighted with the editor's syntaxes.
//! `docs/dev/diff.md` has the design.

mod controller;
mod files;
pub(crate) mod geometry;
mod highlight;
mod layout;
mod model;
mod parts;
mod patch;
mod review;
mod view;

use nsh_core::{element::Style, prelude::*};
pub use parts::{DiffViewClasses, DiffViewPart, DiffViewStyles};

use self::{controller::Dv, model::DiffModel};
use crate::editor::{EditorRange, EditorToken};

/// How a [`DiffView`] lays the two texts out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PropEnum)]
pub enum DiffLayout {
    /// The old text on the left, the new on the right, their lines aligned.
    #[default]
    Split,
    /// The new text, the lines deleted above where they were.
    Unified,
}

/// What a [`DiffView`] highlights within changed lines.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PropEnum)]
pub enum DiffInline {
    /// Words, joining those one character apart, so a phrase reads as one
    /// change.
    #[default]
    WordAlt,
    /// Each word.
    Word,
    /// Characters.
    Char,
    /// Nothing: the lines' tints only.
    None,
}

/// How a [`DiffView`] marks changed lines beside their numbers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PropEnum)]
pub enum DiffIndicators {
    /// A bar at the gutter's edge.
    #[default]
    Bars,
    /// `+` and `−` before the text.
    Classic,
    /// Their backgrounds alone.
    None,
}

/// A side of a diff.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PropEnum)]
pub enum DiffSide {
    /// The old text.
    Old,
    /// The new text.
    #[default]
    New,
}

/// A change of a [`DiffView`]: lines of the old text that became lines of
/// the new one. Lines count from 0; a side's count is 0 for a pure
/// insertion or deletion (its start is then where the lines would be).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, JsObject)]
#[non_exhaustive]
pub struct DiffHunk {
    /// Its index among the changes.
    pub index: u32,
    /// The first old line it replaces.
    pub old_start: u32,
    /// How many old lines it replaces (deleted lines).
    pub old_lines: u32,
    /// The first new line it puts there.
    pub new_start: u32,
    /// How many new lines it puts there (added lines).
    pub new_lines: u32,
    /// The index of its file in `files()` (0 for two texts). With a patch
    /// of several files, `index` counts across them in order, and the
    /// lines count in its file's texts (the hunks' lines of that file).
    pub file: u32,
}

/// Where a change of a [`DiffView`] is in its rows (`hunkBounds()`): what
/// an overview ruler beside the view marks.
#[derive(Debug, Clone, Copy, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct DiffHunkBounds {
    /// Its index among the changes (`hunks()`).
    pub index: u32,
    /// Its rows' box in the box of every row (the content `onScroll`
    /// reports the size of): from the top of its first row to the bottom
    /// of its last, the annotations under them included, across the view.
    pub bounds: Bounds<Points>,
}

/// What a [`DiffView`]'s texts differ by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, JsObject)]
#[non_exhaustive]
pub struct DiffStats {
    /// Lines added.
    pub added: u32,
    /// Lines deleted.
    pub deleted: u32,
    /// Changes (hunks).
    pub hunks: u32,
}

impl DiffStats {
    /// The counts of `model`.
    pub(crate) fn of(model: &DiffModel) -> DiffStats {
        let (added, deleted) = model.stats();
        DiffStats {
            added: added as u32,
            deleted: deleted as u32,
            hunks: model.hunks.len() as u32,
        }
    }
}

/// What [`DiffView::stats`] counts with: the props of a [`DiffView`] that
/// change what differs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, JsObject)]
#[non_exhaustive]
pub struct DiffStatsOptions {
    /// Whitespace changes do not count (default false), as
    /// [`DiffViewProps::ignore_whitespace`].
    #[prop(default)]
    pub ignore_whitespace: bool,
}

/// A separator of a [`DiffView`] (`renderSeparator`): unchanged lines
/// collapsed between changes, or a patch's hunk header.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, JsObject)]
#[non_exhaustive]
pub struct DiffSeparator {
    /// Which gap of unchanged lines it collapses: 0 before the first
    /// change, `i` between changes `i - 1` and `i` (`expand(gap, ..)`).
    pub gap: u32,
    /// How many lines it hides (0 for a patch's hunk header).
    pub lines: u32,
    /// It is before the first change (it expands upward only).
    pub first: bool,
    /// It is after the last change (it expands downward only).
    pub last: bool,
    /// A patch's hunk header (what follows its `@@ … @@`: a function's
    /// name).
    #[prop(skip_none)]
    pub header: Option<SharedString>,
}

/// Which way an expansion of a separator shows lines.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PropEnum)]
pub enum DiffExpand {
    /// Every line it hides.
    #[default]
    All,
    /// Lines above it: those after the change above (they show under that
    /// change).
    Up,
    /// Lines below it: those before the change below.
    Down,
}

/// The texts after a change was reverted or kept (`onChange`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, JsObject)]
#[non_exhaustive]
pub struct DiffChange {
    /// The old text.
    pub old_value: String,
    /// The new text.
    pub new_value: String,
}

/// A line of a side (`onLineNumberPress`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, JsObject)]
#[non_exhaustive]
pub struct DiffLine {
    /// The side.
    pub side: DiffSide,
    /// The line's index in the diff's text for this side, from 0. Use this
    /// with other 0-based `DiffView` APIs such as [`DiffAnnotation::line`],
    /// [`DiffLineRange`], and `setSelectedLines`.
    pub line: u32,
    /// The one-based line number shown in the gutter, including any patch
    /// offset. Use this for display or matching source/patch line numbers.
    pub number: u64,
    /// The index of its file among the patch's (`files()`); none for two
    /// texts. `number` counts in that file.
    #[prop(skip_none)]
    pub file: Option<u32>,
}

/// Lines `start` to `end` (both included, from 0) of a side: the lines
/// selected on the line numbers (`onLineSelectionChange`), or the line an
/// annotation is added to (`renderAddAnnotation`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, JsObject)]
#[non_exhaustive]
pub struct DiffLineRange {
    /// The side.
    pub side: DiffSide,
    /// The first line.
    pub start: u32,
    /// The last line (`start` or after).
    pub end: u32,
}

/// The app's content under a line of a [`DiffView`] (a review comment, a
/// thread), drawn by `renderAnnotation` across the line's side, as tall as
/// it lays out. It is made the first time its line comes in view or near it,
/// and stays made while its line shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, JsObject)]
#[non_exhaustive]
pub struct DiffAnnotation {
    /// Who it is, unique among the annotations: the app finds its content
    /// by it.
    pub id: SharedString,
    /// The side of its line.
    pub side: DiffSide,
    /// Its line, from 0.
    pub line: u32,
}

/// A range of one side's text that the app styles (`decorations`): the
/// colors of its own highlighter, a symbol it marks. It is the editor's
/// `EditorDecoration` for one side of a diff: `range`, `class`, `style`,
/// `token`, `lineClass` and `lineStyle` mean what they mean there, with
/// `side` (and, for a patch, `path`) saying whose text `range` counts in.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct DiffDecoration {
    /// The side whose text it styles.
    pub side: DiffSide,
    /// With a `patch`, the file whose text it styles: its `path`, as
    /// `files()` gives it. Its `range` then counts in that file's lines
    /// (its line numbers less one), of which the view shows the lines of
    /// its hunks only. A decoration without one styles nothing then; with
    /// two texts the path is not read.
    #[prop(skip_none)]
    pub path: Option<SharedString>,
    /// What it styles: lines from 0 and UTF-16 columns of `side`'s text
    /// (as the editor's ranges). A column past its line's end is the end,
    /// and a range past the last line styles nothing there.
    pub range: EditorRange,
    /// Tailwind classes of the range's text (colors, weights, `italic`,
    /// `underline`, `bg-*`).
    #[prop(skip_none)]
    pub class: Option<SharedString>,
    /// The inline style of the range's text, over `class`.
    #[prop(skip_none)]
    pub style: Option<Style>,
    /// The kind of token its text is, colored as the built-in highlighting
    /// colors it, in place of what that found there. Its `class` and
    /// `style` apply over the token's colors.
    #[prop(skip_none)]
    pub token: Option<EditorToken>,
    /// Tailwind classes of the rows of the lines it covers on its side
    /// (a background), over the change's tint.
    #[prop(skip_none)]
    pub line_class: Option<SharedString>,
    /// The inline style of those rows, over `lineClass`.
    #[prop(skip_none)]
    pub line_style: Option<Style>,
}

impl DiffDecoration {
    /// Styles `range` of `side`'s text (with nothing yet: set a class, a
    /// style or a token).
    pub fn new(side: DiffSide, range: EditorRange) -> DiffDecoration {
        DiffDecoration {
            side,
            range,
            ..Default::default()
        }
    }

    /// Sets the file of a patch it styles.
    pub fn path(mut self, path: impl Into<SharedString>) -> DiffDecoration {
        self.path = Some(path.into());
        self
    }

    /// Sets the Tailwind classes of the range's text.
    pub fn class(mut self, class: impl Into<SharedString>) -> DiffDecoration {
        self.class = Some(class.into());
        self
    }

    /// Sets the inline style of the range's text.
    pub fn style(mut self, style: impl Into<Style>) -> DiffDecoration {
        self.style = Some(style.into());
        self
    }

    /// Sets the kind of token the range's text is.
    pub fn token(mut self, token: EditorToken) -> DiffDecoration {
        self.token = Some(token);
        self
    }

    /// Sets the Tailwind classes of the rows of the lines it covers.
    pub fn line_class(mut self, class: impl Into<SharedString>) -> DiffDecoration {
        self.line_class = Some(class.into());
        self
    }

    /// Sets the inline style of the rows of the lines it covers.
    pub fn line_style(mut self, style: impl Into<Style>) -> DiffDecoration {
        self.line_style = Some(style.into());
        self
    }
}

/// Lines of one side of a [`DiffView`] in its viewport, one after another
/// (`visibleRange()`): `start` to `end`, both included.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, JsObject)]
#[non_exhaustive]
pub struct DiffVisibleLines {
    /// With a `patch`, the file they are in: its `path`, as `files()`
    /// gives it. They then count in that file's lines (their line numbers
    /// less one), as a [`DiffDecoration`]'s range does. None for two
    /// texts.
    #[prop(skip_none)]
    pub path: Option<SharedString>,
    /// The first line, from 0.
    pub start: u32,
    /// The last line (`start` or after).
    pub end: u32,
}

/// The lines of each side a [`DiffView`] shows in its viewport
/// (`visibleRange()`, `onVisibleRangeChange`), the lines of rows partly
/// shown included: what an app decorating only the lines in view
/// decorates. Each side's lines are runs of consecutive lines, in the
/// order of their rows: collapsed lines, a patch's hunk header or file
/// header between rows start a new run, so a run never covers lines that
/// do not show. Before the view is laid out, both are empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, JsObject)]
#[non_exhaustive]
pub struct DiffVisibleRange {
    /// The old text's lines in view.
    pub old: Vec<DiffVisibleLines>,
    /// The new text's lines in view.
    pub new: Vec<DiffVisibleLines>,
}

/// How [`DiffViewApi::reveal_line`] finds a line and where it puts it.
///
/// ```
/// # use nsh_base::DiffRevealOptions;
/// # use nsh_core::ScrollAlignment;
/// let options = DiffRevealOptions::default()
///     .path("src/main.rs")
///     .vertical(ScrollAlignment::Center);
/// ```
#[derive(Debug, Clone, PartialEq, JsObject)]
#[non_exhaustive]
#[prop(exact)]
pub struct DiffRevealOptions {
    /// With a `patch`, the file the line is in: its `path`, as `files()`
    /// gives it. The line then counts in that file's lines (its line
    /// number less one), as a [`DiffDecoration`]'s range does. A patch
    /// shows only its hunks' lines: another line is not revealed, nor is
    /// any without a path. With two texts the path is not read.
    #[prop(skip_none)]
    pub path: Option<SharedString>,
    /// Where the line goes in the viewport (default `"nearest"`: nowhere
    /// new while it is in full view, else at the edge it is past).
    #[prop(default = ScrollAlignment::Nearest)]
    pub vertical: ScrollAlignment,
    /// Animate the scroll (default true), as `goToHunk`'s.
    #[prop(default = true)]
    pub animated: bool,
}

impl Default for DiffRevealOptions {
    fn default() -> Self {
        DiffRevealOptions {
            path: None,
            vertical: ScrollAlignment::Nearest,
            animated: true,
        }
    }
}

impl DiffRevealOptions {
    /// Sets the file of a patch the line is in.
    pub fn path(mut self, path: impl Into<SharedString>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// Sets where the line goes in the viewport.
    pub fn vertical(mut self, alignment: ScrollAlignment) -> Self {
        self.vertical = alignment;
        self
    }

    /// Sets whether the scroll animates.
    pub fn animated(mut self, animated: bool) -> Self {
        self.animated = animated;
        self
    }
}

/// How a file of a [`DiffView`]'s patch changed, in git's terms.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PropEnum)]
pub enum DiffFileStatus {
    /// Its lines changed (or only its mode).
    #[default]
    Modified,
    /// A new file.
    Added,
    /// A deleted file.
    Deleted,
    /// Moved from `oldPath` (its lines may have changed too).
    Renamed,
    /// Copied from `oldPath`.
    Copied,
}

/// A file of a [`DiffView`]'s patch (`files()`, `renderFileHeader`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, JsObject)]
#[non_exhaustive]
pub struct DiffFile {
    /// Its index among the patch's files.
    pub index: u32,
    /// Its path: the new one, or the old one of a deleted file.
    pub path: SharedString,
    /// The path it was renamed or copied from.
    #[prop(skip_none)]
    pub old_path: Option<SharedString>,
    /// How it changed.
    pub status: DiffFileStatus,
    /// Its contents are binary: the patch shows no lines of it.
    pub binary: bool,
    /// Lines added.
    pub added: u32,
    /// Lines deleted.
    pub deleted: u32,
    /// Its changes (hunks).
    pub hunks: u32,
    /// The index of its first change among all the patch's (`goToHunk`).
    pub first_hunk: u32,
    /// Its lines are hidden under its header.
    pub collapsed: bool,
}

/// The changes between two texts, as code review tools show them: side by
/// side (`layout="split"`) or one over the other (`"unified"`), the words
/// changed within lines highlighted, the unchanged lines between changes
/// collapsed into separators that expand, highlighted with the editor's
/// syntaxes. The texts are `oldValue` and `newValue`, or the files of a
/// unified `patch` (`git diff`'s, a pull request's), each under a header. Changes revert or keep
/// one at a time through the ref (`revertHunk`, `acceptHunk`), which the
/// app's `renderHunkActions` calls; `onChange` reports the texts then.
#[derive(Clone, Copy, PartialEq, Props)]
pub struct DiffViewProps {
    /// The old text.
    pub old_value: Prop<Option<SharedString>>,
    /// The new text.
    pub new_value: Prop<Option<SharedString>>,
    /// A unified diff (`git diff`, `diff -u`), shown without the files:
    /// its hunks' lines, numbered as in the files, each hunk under its
    /// header, each file of several under a file header
    /// (`renderFileHeader`). Used when `oldValue` and `newValue` are not
    /// set.
    pub patch: Prop<Option<SharedString>>,
    /// The language, as the editor's `language` (a name, an extension or a
    /// file name); default plain text (with a `patch`, its file's).
    pub language: Prop<Option<SharedString>>,
    /// Whitespace changes do not count (default false): lines that differ
    /// only in whitespace are unchanged. A line break is not whitespace
    /// here: a missing final line break still differs.
    #[prop(default)]
    pub ignore_whitespace: Prop<bool>,
    /// Side by side (default) or one over the other.
    #[prop(default)]
    pub layout: Prop<DiffLayout>,
    /// What is highlighted within changed lines.
    #[prop(default)]
    pub inline: Prop<DiffInline>,
    /// How changed lines are marked beside their numbers.
    #[prop(default)]
    pub indicators: Prop<DiffIndicators>,
    /// Unchanged lines shown around each change (default 3).
    #[prop(default = 3)]
    pub context_lines: Prop<u32>,
    /// Every unchanged line shows: nothing is collapsed.
    #[prop(default)]
    pub expand_all: Prop<bool>,
    /// The line numbers (default true).
    #[prop(default = true)]
    pub line_numbers: Prop<bool>,
    /// Changed lines are tinted (default true).
    #[prop(default = true)]
    pub background: Prop<bool>,
    /// The font family (default the theme's `font-mono`, else the
    /// system's monospaced font).
    pub font_family: Prop<Option<SharedString>>,
    /// The font size, in points (default 13).
    #[prop(default = Points(13.0))]
    pub font_size: Prop<Points>,
    /// The height of a row, in points (default 20; in a terminal a row is
    /// one Cell, whatever this is).
    #[prop(default = Points(20.0))]
    pub line_height: Prop<Points>,
    /// The separators of collapsed lines, drawn by the app (by default a
    /// row of `⋯` and the count, which expands them all when pressed).
    pub render_separator: Prop<Option<Renderer<DiffSeparator>>>,
    /// Actions on a change (Revert, Keep), drawn by the app at the top
    /// right of each change in view; they call the ref's `revertHunk` /
    /// `acceptHunk` with the hunk's `index`.
    pub render_hunk_actions: Prop<Option<Renderer<DiffHunk>>>,
    /// Classes of the view's parts, after their own styles.
    #[prop(default)]
    pub classes: Prop<DiffViewClasses>,
    /// Inline styles of the view's parts, over their classes.
    #[prop(default)]
    pub styles: Prop<DiffViewStyles>,
    /// Long lines wrap at the side's width, rather than scrolling
    /// sideways; a split row is as tall as its taller side.
    #[prop(default)]
    pub soft_wrap: Prop<bool>,
    /// Extra space around the diff content in its scroll view (e.g. `top` to
    /// scroll under a translucent header, `bottom` for controls floating over
    /// the diff, `left`/`right` for horizontal margins).
    #[prop(default)]
    pub content_inset: Prop<EdgeInsets>,
    /// A tap on code selects that line just like a tap in the gutter and
    /// emits `onLineNumberPress`. Text selection still owns long presses.
    #[prop(default)]
    pub select_line_on_press: Prop<bool>,
    /// The app's content under lines (review comments), each drawn by
    /// `renderAnnotation`.
    #[prop(default)]
    pub annotations: Prop<Vec<DiffAnnotation>>,
    /// The content of an annotation, across its line's side under the
    /// line, as tall as it lays out.
    pub render_annotation: Prop<Option<Renderer<DiffAnnotation>>>,
    /// The app's control to add an annotation (a `+`), at the right of the
    /// gutter of the line the pointer is over and of the last selected
    /// line: for the selected lines when the line is one of them, else for
    /// that line.
    pub render_add_annotation: Prop<Option<Renderer<DiffLineRange>>>,
    /// The header above each file of a `patch`, drawn by the app across
    /// the view, one row tall (by default the path, `+` and `−` counts,
    /// and a press collapses or expands the file; the app's header calls
    /// the ref's `toggleFile`). Headers show when the patch has several
    /// files or this is set.
    pub render_file_header: Prop<Option<Renderer<DiffFile>>>,
    /// Ranges of either side's text the app styles: the colors of its own
    /// highlighter (a TextMate theme's, a language server's semantic
    /// tokens), a symbol it marks. New texts keep them on the same lines
    /// and columns, until the app sets new ones.
    #[prop(default)]
    pub decorations: Prop<Vec<DiffDecoration>>,
    /// The built-in syntax highlighting (default true). Off, the texts are
    /// not parsed, and the app's decorations color them alone.
    #[prop(default = true)]
    pub highlighting: Prop<bool>,
}

/// The events of a [`DiffView`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum DiffViewEvent {
    /// A change was reverted or kept (`revertHunk`, `acceptHunk`): the
    /// texts now. Set them as `oldValue` and `newValue`.
    #[args(change)]
    Change(DiffChange),
    /// A line number was pressed (a comment's place).
    #[args(line)]
    LineNumberPress(DiffLine),
    /// The texts were diffed: the lines added and deleted and the changes,
    /// when they differ from those reported last (first when the view is
    /// made).
    #[args(stats)]
    StatsChange(DiffStats),
    /// The lines selected on the line numbers changed (a press, a drag, a
    /// Shift-press, other texts): the lines, `null` for none.
    #[args(range)]
    LineSelectionChange(Option<DiffLineRange>),
    /// A file of the patch was collapsed or expanded (its header pressed,
    /// or the ref's `collapseFile`, `expandFile`, `toggleFile`): the file
    /// now.
    #[args(file)]
    FileToggle(DiffFile),
    /// The rows scrolled, or the viewport or the rows changed size (a
    /// resize; other texts, layout or wrapping; a file or separator
    /// expanded or collapsed; an annotation laid out): the rows' offset,
    /// their size and the viewport's, as a `Scroll`'s `onScroll` gives
    /// them, when one differs from those reported last (first once the
    /// view is laid out). The rows scroll vertically, as wide as the
    /// viewport: `offset.x` is 0.
    #[args(offset, content_size, size)]
    Scroll(Point<Points>, Size<Points>, Size<Points>),
    /// Where the changes are in the rows (`hunkBounds()`'s list) changed:
    /// other texts, layout or wrapping, a file or separator expanded or
    /// collapsed, an annotation laid out or a resize moved or resized one,
    /// even when the rows kept their height (first once the view is laid
    /// out). An overview ruler redraws its marks from it.
    #[args(hunk_bounds)]
    HunkBoundsChange(Vec<DiffHunkBounds>),
    /// The lines in the viewport (`visibleRange()`'s) changed: the rows
    /// scrolled, the viewport resized, or the rows changed (other texts,
    /// layout or wrapping, a file or separator expanded or collapsed, an
    /// annotation laid out), when they differ from those reported last
    /// (first once the view is laid out). A scroll within the same rows
    /// reports nothing.
    #[args(visible_range)]
    VisibleRangeChange(DiffVisibleRange),
}

/// The methods of a [`DiffView`]'s ref.
pub struct DiffViewApi {
    dv: Dv,
}

#[methods]
impl DiffViewApi {
    /// The changes, in order.
    pub fn hunks(&self) -> Vec<DiffHunk> {
        self.dv.hunks()
    }

    /// The lines added and deleted, and the changes.
    pub fn stats(&self) -> DiffStats {
        self.dv.stats()
    }

    /// Scrolls change `index` into view (its first row at the top): before
    /// the first layout, once the view has a size.
    pub fn go_to_hunk(&self, index: u32) {
        self.dv.go_to_hunk(index as usize);
    }

    /// Scrolls line `line` (from 0, as a [`DiffDecoration`]'s range counts
    /// it) of `side` into view, placed as `options.vertical` says (default:
    /// only when it is not in full view, at the nearer edge). Collapsed
    /// unchanged lines around it expand from the separator's nearer end
    /// (the first separator's up, the last's down) until it shows with
    /// `contextLines` lines past it, and a collapsed file of a patch
    /// expands (`onFileToggle`). In a patch the line counts in the file at
    /// `options.path`. A line past the side's last, or one the patch does
    /// not show, does nothing. Before the first layout, it scrolls once
    /// the view has a size.
    pub fn reveal_line(&self, side: DiffSide, line: u32, options: Option<DiffRevealOptions>) {
        self.dv
            .reveal_line(side, line as usize, options.unwrap_or_default());
    }

    /// Puts change `index`'s old lines back in the new text, and reports
    /// the texts (`onChange`).
    pub fn revert_hunk(&self, index: u32) {
        self.dv.revert_hunk(index as usize);
    }

    /// Makes change `index`'s new lines the old text's, and reports the
    /// texts (`onChange`).
    pub fn accept_hunk(&self, index: u32) {
        self.dv.accept_hunk(index as usize);
    }

    /// Shows lines separator `gap` hides: all of them, or `lines` (default
    /// 20) above or below it.
    pub fn expand(&self, gap: u32, direction: Option<DiffExpand>, lines: Option<u32>) {
        self.dv.expand(
            gap as usize,
            direction.unwrap_or_default(),
            lines.unwrap_or(20) as usize,
        );
    }

    /// Shows every unchanged line.
    pub fn expand_all(&self) {
        self.dv.expand_everything();
    }

    /// Collapses the unchanged lines again.
    pub fn collapse_all(&self) {
        self.dv.collapse_all();
    }

    /// Line `line` (from 0) of `side` as `onLineNumberPress` reports it:
    /// its gutter `number` and, for a patch, its `file`. Use it on the ends
    /// of a [`DiffLineRange`] to tell the file and file lines it covers;
    /// `null` past the side's last line.
    pub fn line_info(&self, side: DiffSide, line: u32) -> Option<DiffLine> {
        self.dv.line_info(side, line as usize)
    }

    /// The lines selected on the line numbers, `null` for none.
    pub fn selected_lines(&self) -> Option<DiffLineRange> {
        self.dv.selection.get_untracked()
    }

    /// Selects lines (`null`: none), as pressing their numbers does, but
    /// without `onLineSelectionChange`; lines past the side's are left
    /// out.
    pub fn set_selected_lines(&self, range: Option<DiffLineRange>) {
        self.dv.set_selected_lines(range);
    }

    /// The selected lines' text (their line breaks between them), empty
    /// when none are selected.
    pub fn selected_text(&self) -> String {
        self.dv.selected_text()
    }

    /// Scrolls the next change to the top: the one after the change gone
    /// to last while the view stays there, else the first below the top
    /// of the view (after the last, the first). Its index, `null` without
    /// changes.
    pub fn next_hunk(&self) -> Option<u32> {
        self.dv.next_hunk().map(|i| i as u32)
    }

    /// Scrolls the previous change to the top: the one before the change
    /// gone to last while the view stays there, else the last above the
    /// top of the view (before the first, the last). Its index, `null`
    /// without changes.
    pub fn previous_hunk(&self) -> Option<u32> {
        self.dv.previous_hunk().map(|i| i as u32)
    }

    /// The change gone to last while the view stays there, else the one
    /// at the top of the view, else the first below it in view: its index,
    /// `null` when none is in view.
    pub fn current_hunk(&self) -> Option<u32> {
        self.dv.current_hunk().map(|i| i as u32)
    }

    /// The files of the patch, in order, with their counts (empty for two
    /// texts).
    pub fn files(&self) -> Vec<DiffFile> {
        self.dv.files()
    }

    /// Scrolls the header of the file at `path` (its `path`) to the top:
    /// before the first layout, once the view has a size.
    pub fn scroll_to_file(&self, path: String) {
        self.dv.scroll_to_file(&path);
    }

    /// Hides the lines of the file at `path`: its header stays.
    pub fn collapse_file(&self, path: String) {
        self.dv.set_file_collapsed(&path, Some(true));
    }

    /// Shows the lines of the file at `path` again.
    pub fn expand_file(&self, path: String) {
        self.dv.set_file_collapsed(&path, Some(false));
    }

    /// Collapses the file at `path`, or expands it when it is collapsed.
    pub fn toggle_file(&self, path: String) {
        self.dv.set_file_collapsed(&path, None);
    }

    /// Where each change is in the rows (the content `onScroll` reports
    /// the size of), in order: the marks of an overview ruler. The changes
    /// of a collapsed file have none.
    pub fn hunk_bounds(&self) -> Vec<DiffHunkBounds> {
        self.dv.hunk_bounds()
    }

    /// The lines of each side in the viewport, the lines of rows partly
    /// shown included (`onVisibleRangeChange` reports them as they
    /// change).
    pub fn visible_range(&self) -> DiffVisibleRange {
        self.dv.visible_range()
    }

    /// How far the rows are scrolled down (`x` is always 0: each side
    /// scrolls horizontally on its own).
    pub fn scroll_offset(&self) -> Point<Points> {
        self.dv.scroll_offset()
    }

    /// Scrolls the rows to `offset.y` (as far as they go) at once, as a
    /// scroll bar's thumb dragged by the pointer follows it; the sides keep
    /// their horizontal scroll (`offset.x` is ignored).
    pub fn set_scroll_offset(&self, offset: Point<Points>) {
        self.dv.set_scroll_offset(offset.y);
    }
}

#[module]
impl DiffView {
    /// What `old_text` and `new_text` differ by, as a [`DiffView`] showing
    /// them reports it (`stats()`, `onStatsChange`), without mounting one.
    pub fn stats(
        old_text: String,
        new_text: String,
        options: Option<DiffStatsOptions>,
    ) -> DiffStats {
        let options = options.unwrap_or_default();
        DiffStats::of(&DiffModel::compute_with(
            &old_text,
            &new_text,
            options.ignore_whitespace,
        ))
    }
}

/// The changes between two texts, side by side or one over the other, the
/// words changed within lines highlighted and unchanged lines collapsed;
/// only the rows in view are made, so long files scroll as short ones do.
#[component(methods = DiffViewApi)]
pub fn DiffView(props: DiffViewProps, cx: Scope<DiffViewEvent>) -> impl IntoElement {
    let dv = Dv::new(props, cx);
    cx.methods(DiffViewApi { dv: dv.clone() });
    view::render(dv)
}
