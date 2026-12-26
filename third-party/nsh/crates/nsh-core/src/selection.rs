//! A selection across the texts of a selectable view (a `View` with
//! `selectable`, a selectable `TextView`): one range from a point in one text
//! to a point in another, in document order, as a browser selects across
//! the elements of a page.
//!
//! The model is platform-independent and runs where the gestures are: on
//! each platform's main thread, which knows the texts' layouts. A backend
//! lists the texts of an area in document order ([`SelectionTexts`]: their
//! content, frames and hit-testing), feeds the model its gestures (pointer
//! presses and drags with their click count, a long press, the handles'
//! drags, select all, the keys that extend it) and draws what
//! [`SelectionModel::ranges`] says, with its own highlight, handles and
//! menus; copying takes [`SelectionModel::text`].
//!
//! Offsets are UTF-16 code units, as everywhere text crosses to the
//! platforms (`TextLine::start`); the model never puts one inside a
//! surrogate pair.
//!
//! A point is hit-tested across the texts as a browser does, in reading
//! order: a point inside a text's frame is in that text; otherwise, when the
//! point sits below a text in a closer, horizontally disjoint column than any
//! text whose row contains the point, it stays in that column (clamping to the
//! vertically nearer text above or below in the column, but not one below the
//! end of the point's row) so multi-column gaps, card margins, space beneath a
//! shorter sidebar and unequal-height table cells do not jump sideways or into
//! the next row (a text on one line with the line just above the point's row,
//! in that row's column, is that line's tail and no column: past the end of a
//! shorter row the point stays on its row, as a browser hit-tests the row's
//! line box); otherwise, among the texts whose rows (vertical
//! extent) contain the point, the horizontally nearest one; above every text,
//! the first text's start; below every text and in no text's column, the last
//! text's end; between rows or below a column, the vertically
//! nearer text above or below in the point's column (with the text above on a
//! tie). A point is clamped into the chosen text's frame before
//! [`SelectionTexts::offset_at`].
//!
//! Words are runs of letters, digits, `_` and combining marks, with the
//! apostrophes inside them (`don't`), runs of spaces, or single other
//! characters: punctuation, an emoji, each CJK ideograph or kana (scripts
//! written without spaces between words). A long
//! press on a touch screen selects a token, as the phones' own text views keep
//! a link or an address whole: the punctuation of a hostname, URL, path or id
//! between two words joins them into one (`demo-app.pages.dev`,
//! `https://x.y/a-b?c=1`, `~/a/b-c.md`, `v0.5.1`), while a sentence's last word
//! (`foo.`) is still the word alone. A double click selects the word alone, as
//! desktops and browsers do.

use std::{ops::Range, sync::Arc};

use crate::{
    AttributedText, Color,
    geometry::{Bounds, Percentage, Point, Points, point, size},
    text::escape_html,
};

mod document;

#[doc(hidden)]
pub use document::{DocumentLine, SelectionDocument};

/// A place in the texts of an area: a text (its index in document order)
/// and a UTF-16 offset in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct TextPosition {
    /// The text, in document order.
    pub text: usize,
    /// The UTF-16 offset in the text (0 ..= its length).
    pub offset: u32,
}

impl TextPosition {
    /// Offset `offset` of text `text`.
    pub const fn new(text: usize, offset: u32) -> Self {
        Self { text, offset }
    }
}

/// What a backend knows of the texts of one selectable view, in document
/// order (the area's subtree, depth first): their content, where they are
/// and which character is where. Coordinates are the area's (its top left
/// is the origin, y down), scroll offsets of the views between applied.
pub trait SelectionTexts {
    /// How many texts take part.
    fn len(&self) -> usize;

    /// Whether none takes part.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Text `i`'s content (attachments are U+FFFC).
    fn content(&self, i: usize) -> &str;

    /// System-detected data at a long press, in UTF-16 units of that text.
    fn detected_data(&self, _pos: TextPosition) -> Option<Range<u32>> {
        None
    }

    /// The UTF-16 range `range` of text `i` as a copy gives it. By default
    /// its content's characters without attachments' placeholders; a
    /// backend that has the texts' runs gives
    /// [`crate::AttributedText::copied_text`], which puts an attachment's
    /// copy text (`copyText`) in its place and leaves hidden runs out
    /// (`visibility: "hidden"` on a span).
    fn copied(&self, i: usize, range: Range<u32>) -> String {
        let content = self.content(i);
        content[byte_offset(content, range.start)..byte_offset(content, range.end)]
            .chars()
            .filter(|&c| c != OBJECT_REPLACEMENT)
            .collect()
    }

    /// Text `i`'s runs, when the backend has them: what
    /// [`SelectionModel::html`] takes bold, italic and links from. `None` by
    /// default (a backend whose texts live on the platform's side), and a
    /// copy is then plain text only. Hidden: only the platforms' copy reads
    /// it so far.
    #[doc(hidden)]
    fn attributed(&self, i: usize) -> Option<&AttributedText> {
        let _ = i;
        None
    }

    /// Text `i`'s content box.
    fn frame(&self, i: usize) -> Bounds<Points>;

    /// Text `i`'s hit box for pointer selection: its content box expanded by
    /// any horizontal auto margins placing it inside its container. Defaults
    /// to [`Self::frame`].
    #[doc(hidden)]
    fn hit_frame(&self, i: usize) -> Bounds<Points> {
        self.frame(i)
    }

    /// The UTF-16 offset of text `i` nearest `point` (inside its content
    /// box; the model clamps points into it first): the caret position a
    /// click there puts, as the text engine hit-tests its lines.
    fn offset_at(&self, i: usize, point: Point<Points>) -> u32;

    /// A stable identity of text `i` (its view's node), so that a
    /// selection follows its texts when others come or go before them
    /// ([`SelectionModel::texts_changed`]). By default its index: texts
    /// are then only clamped.
    fn key(&self, i: usize) -> u64 {
        i as u64
    }

    /// Whether text `i` continues text `i - 1`: the next part of a long
    /// line drawn as several texts, one per wrapped part (the view's
    /// [`ViewProps::continues_text`](crate::ViewProps::continues_text)).
    /// A copy joins the two with nothing between them, and a word or a
    /// paragraph (a double or triple click) runs on across them. By
    /// default none does; the first text never does.
    fn continues(&self, i: usize) -> bool {
        let _ = i;
        false
    }

    /// What a copy puts before text `i` when the selection takes it from
    /// its start: the generated marker drawn beside it that selection
    /// leaves out (a list item's `•` or `2.`, `userSelect: "none"`), so a
    /// copied list keeps its markers as a browser's copy does. `None` by
    /// default.
    fn marker(&self, i: usize) -> Option<&str> {
        let _ = i;
        None
    }

    /// Every line of the area, when it mounts only those in view (the
    /// area's [`ViewProps::selection_document`](crate::ViewProps::selection_document)):
    /// Select All, a copy, and an end that scrolled out of view then cover
    /// the lines no text shows. `None` by default: the texts are all there
    /// is. Hidden: only components set it so far.
    #[doc(hidden)]
    fn document(&self) -> Option<SelectionDocument> {
        None
    }

    /// The line of [`Self::document`] text `i` shows, by its
    /// [`DocumentLine::id`] (the text's
    /// [`ViewProps::document_line`](crate::ViewProps::document_line)); the
    /// parts of a wrapped line all name it.
    #[doc(hidden)]
    fn document_line(&self, i: usize) -> Option<u32> {
        let _ = i;
        None
    }

    /// The box around what the characters `range` of text `i` cover, in
    /// the coordinates of the content boxes ([`Self::frame`]): what
    /// [`SelectionModel::selected_bounds`] unites. `None` by default: the
    /// platform's text engine places characters, the model does not.
    fn range_bounds(&self, i: usize, range: Range<u32>) -> Option<Bounds<Points>> {
        let _ = (i, range);
        None
    }
}

/// What a press, drag or extension selects by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Granularity {
    /// Characters (a press and drag).
    #[default]
    Character,
    /// Words (a double click, then drags by words).
    Word,
    /// Paragraphs: a whole text (a triple click).
    Paragraph,
}

/// What the model selects by: a [`Granularity`], or a long press's tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Unit {
    #[default]
    Character,
    Word,
    /// Words joined by the punctuation of a hostname, URL, path or id
    /// between them (a long press on a touch screen).
    Token,
    Paragraph,
}

impl From<Granularity> for Unit {
    fn from(granularity: Granularity) -> Self {
        match granularity {
            Granularity::Character => Unit::Character,
            Granularity::Word => Unit::Word,
            Granularity::Paragraph => Unit::Paragraph,
        }
    }
}

/// One of the two ends of a selection, for touch handles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handle {
    /// The start (in document order).
    Start,
    /// The end.
    End,
}

/// How far a key moves the focus of a selection ([`SelectionModel::extend`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Movement {
    /// A character (Shift+Left / Right): a cluster of combining marks,
    /// joined emoji or a flag counts as one; from the end of a text to the
    /// start of the next, which is a line break of its own.
    Character,
    /// To the end of the next word or the start of the previous one
    /// (Option+Shift+Left / Right on macOS, Ctrl+Shift+Left / Right
    /// elsewhere), over the spaces and punctuation before it.
    Word,
    /// To the line below or above (Shift+Down / Up), keeping to the x the
    /// first of a run of such moves started from.
    Line,
    /// To the end or start of the line the focus is on (Cmd+Shift+Right /
    /// Left on macOS, Shift+End / Home elsewhere).
    LineEdge,
    /// To the end or start of the paragraph (a text and the texts that
    /// continue it), or of the next or previous one when it is there
    /// already (Option+Shift+Down / Up on macOS).
    Paragraph,
    /// To the end or start of all the texts (Cmd+Shift+Down / Up on macOS,
    /// Ctrl+Shift+End / Home elsewhere).
    Document,
}

/// Which way a key moves the focus of a selection, in document order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Towards the start.
    Backward,
    /// Towards the end.
    Forward,
}

/// The selection of one area: an anchor where it started and a focus
/// where it goes, extended by words or paragraphs after a double or triple
/// click. Methods that change it return whether it changed, so the backend
/// redraws only then.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SelectionModel {
    anchor: Option<TextPosition>,
    focus: Option<TextPosition>,
    granularity: Unit,
    /// The unit (word, paragraph) around the anchor that a drag by words
    /// or paragraphs keeps selected.
    anchor_unit: Option<(TextPosition, TextPosition)>,
    /// The keys of the texts of the anchor, the focus and the anchor unit's
    /// ends ([`SelectionTexts::key`]), as of the last change.
    keys: [Option<u64>; 4],
    /// The anchor's and the focus's text up to them, as of the last change:
    /// what tells other text put in their place from text that grew.
    before: [String; 2],
    /// The x (area coordinates) a run of [`Movement::Line`] keeps to.
    goal_x: Option<f32>,
    /// The focus is at the end of a line rather than at the start of the
    /// next, which is the same offset where a line wraps: where
    /// [`Movement::LineEdge`] forward put it.
    upstream: bool,
    /// The selection in the area's whole document, when it has one
    /// ([`SelectionTexts::document`]): the ends above are then where it
    /// meets the mounted texts.
    whole: Option<Box<document::Whole>>,
}

impl SelectionModel {
    /// No selection.
    pub fn new() -> Self {
        Self::default()
    }

    /// Nothing is selected (no range, or an empty one).
    pub fn is_empty(&self) -> bool {
        if let Some(whole) = &self.whole {
            return whole.is_empty();
        }
        self.bounds().is_none_or(|(start, end)| start == end)
    }

    /// A pointer press at `point`: one click puts the anchor there (nothing
    /// selected until a drag), two select the word, three the paragraph
    /// (the whole text); `extend` (Shift) extends the selection from its
    /// anchor to `point` instead, by the current granularity.
    pub fn press(
        &mut self,
        texts: &impl SelectionTexts,
        point: Point<Points>,
        clicks: u32,
        extend: bool,
    ) -> bool {
        let Some(pos) = hit(texts, point) else {
            return self.clear();
        };
        self.forget_keys();
        if let Some(document) = texts.document() {
            let Some(at) = Self::document_position(texts, &document, pos) else {
                return self.clear();
            };
            return self.change_document(texts, &document, Some(pos), |model, lines| {
                model.press_at(lines, at, clicks, extend);
            });
        }
        self.press_at(texts, pos, clicks, extend)
    }

    /// [`Self::press`] at position `pos`.
    fn press_at(
        &mut self,
        texts: &impl SelectionTexts,
        pos: TextPosition,
        clicks: u32,
        extend: bool,
    ) -> bool {
        let before = self.bounds();
        if extend && self.anchor.is_some() {
            self.extend_to(texts, pos);
            self.remember(texts);
            return self.bounds() != before;
        }
        let granularity = match clicks {
            0 | 1 => Granularity::Character,
            2 => Granularity::Word,
            _ => Granularity::Paragraph,
        };
        self.select_unit(texts, pos, granularity.into());
        self.remember(texts);
        self.bounds() != before
    }

    /// The pointer moved to `point` while pressed: the focus follows, by
    /// the press's granularity (from text to text: above the first text is
    /// its start, below the last its end, between two the nearer edge).
    pub fn drag(&mut self, texts: &impl SelectionTexts, point: Point<Points>) -> bool {
        if self.anchor.is_none() && self.whole.is_none() {
            return false;
        }
        let Some(pos) = hit(texts, point) else {
            return false;
        };
        let before = self.bounds();
        self.forget_keys();
        if let Some(document) = texts.document() {
            let Some(at) = Self::document_position(texts, &document, pos) else {
                return false;
            };
            return self.change_document(texts, &document, Some(pos), |model, lines| {
                if model.anchor.is_some() {
                    model.extend_to(lines, at);
                }
            });
        }
        self.extend_to(texts, pos);
        self.remember(texts);
        self.bounds() != before
    }

    /// Selects the token at `point` (a long press on a touch screen): a
    /// hostname, URL, path or id whole, or else the word.
    pub fn select_word_at(&mut self, texts: &impl SelectionTexts, point: Point<Points>) -> bool {
        let before = self.bounds();
        let Some(pos) = hit(texts, point) else {
            return self.clear();
        };
        self.forget_keys();
        if let Some(document) = texts.document() {
            let Some(at) = Self::document_position(texts, &document, pos) else {
                return self.clear();
            };
            return self.change_document(texts, &document, None, |model, lines| {
                model.select_unit(lines, at, Unit::Token);
            });
        }
        self.select_unit(texts, pos, Unit::Token);
        self.remember(texts);
        self.bounds() != before
    }

    /// Handle `handle` dragged to `point`: that end moves, the other stays
    /// (they swap when one passes the other).
    pub fn move_handle(
        &mut self,
        texts: &impl SelectionTexts,
        handle: Handle,
        point: Point<Points>,
    ) -> bool {
        let Some(pos) = hit(texts, point) else {
            return false;
        };
        if let Some(document) = texts.document() {
            let Some(at) = Self::document_position(texts, &document, pos) else {
                return false;
            };
            self.forget_keys();
            return self.change_document(texts, &document, Some(pos), |model, lines| {
                model.move_handle_to(lines, handle, at);
            });
        }
        self.move_handle_to(texts, handle, pos)
    }

    /// [`Self::move_handle`] to position `pos`.
    fn move_handle_to(
        &mut self,
        texts: &impl SelectionTexts,
        handle: Handle,
        pos: TextPosition,
    ) -> bool {
        let Some((start, end)) = self.bounds() else {
            return false;
        };
        // The end that stays becomes the anchor: from here on the selection
        // is by characters, as handles move.
        let fixed = match handle {
            Handle::Start => end,
            Handle::End => start,
        };
        self.anchor = Some(fixed);
        self.focus = Some(pos);
        self.granularity = Unit::Character;
        self.anchor_unit = None;
        self.forget_keys();
        self.remember(texts);
        self.bounds() != Some((start, end))
    }

    /// Selects a range of UTF-16 positions, for assistive technologies and
    /// programmatic selection. Offsets clamp to the text and character boundary;
    /// a position naming a missing text clears the selection.
    pub fn select_range(
        &mut self,
        texts: &impl SelectionTexts,
        start: TextPosition,
        end: TextPosition,
    ) -> bool {
        if start.text >= texts.len() || end.text >= texts.len() {
            return self.clear();
        }
        if let Some(document) = texts.document() {
            let at = |pos| Self::document_position(texts, &document, clamp_position(texts, pos));
            let Some((start, end)) = at(start).zip(at(end)) else {
                return self.clear();
            };
            self.forget_keys();
            return self.change_document(texts, &document, None, |model, lines| {
                model.select_range(lines, start, end);
            });
        }
        let before = self.bounds();
        self.anchor = Some(clamp_position(texts, start));
        self.focus = Some(clamp_position(texts, end));
        self.granularity = Unit::Character;
        self.anchor_unit = None;
        self.forget_keys();
        self.remember(texts);
        self.bounds() != before
    }

    /// Selects every text of the area, and every line of its document.
    pub fn select_all(&mut self, texts: &impl SelectionTexts) -> bool {
        if let Some(document) = texts.document() {
            self.forget_keys();
            return self.change_document(texts, &document, None, |model, lines| {
                model.select_all(lines);
            });
        }
        if texts.is_empty() {
            return self.clear();
        }
        let last = texts.len() - 1;
        self.select_range(
            texts,
            TextPosition::new(0, 0),
            TextPosition::new(last, utf16_len(texts.content(last))),
        )
    }

    /// Clears the selection.
    pub fn clear(&mut self) -> bool {
        let had = self.anchor.is_some() || self.whole.is_some();
        *self = Self::default();
        had
    }

    /// A key extends the selection (Shift with an arrow key, Home or End):
    /// the focus moves by `movement` towards `direction` and the anchor
    /// stays, from a press's caret too. A selection of words or paragraphs
    /// (a double or triple click) has no direction yet: the end `direction`
    /// points to moves, as in desktop text views. Nothing happens without
    /// an anchor (nothing pressed in the area) or texts.
    pub fn extend(
        &mut self,
        texts: &impl SelectionTexts,
        movement: Movement,
        direction: Direction,
    ) -> bool {
        if let Some(document) = texts.document() {
            return self.extend_document(texts, &document, movement, direction);
        }
        let Some((anchor, focus)) = self.directed(direction) else {
            return false;
        };
        if anchor.text >= texts.len() || focus.text >= texts.len() {
            return false;
        }
        let before = self.bounds();
        let forward = direction == Direction::Forward;
        let mut goal_x = None;
        let mut upstream = false;
        let to = match movement {
            Movement::Character => step(texts, focus, forward),
            Movement::Word => word_step(texts, focus, forward),
            Movement::Line | Movement::LineEdge => {
                let to;
                (to, goal_x, upstream) = self.line_move(texts, focus, movement, forward);
                to
            }
            Movement::Paragraph => paragraph_step(texts, focus, forward),
            Movement::Document => document_edge(texts, forward),
        };
        self.anchor = Some(anchor);
        self.focus = Some(clamp_position(texts, to));
        self.granularity = Unit::Character;
        self.anchor_unit = None;
        self.goal_x = goal_x;
        self.upstream = upstream;
        self.remember(texts);
        self.bounds() != before
    }

    /// The anchor and the focus a key towards `direction` extends: as they
    /// are, or a selection of words' or paragraphs' ends so that the one
    /// `direction` points to moves. `None` without an anchor.
    fn directed(&self, direction: Direction) -> Option<(TextPosition, TextPosition)> {
        let (anchor, focus) = (self.anchor?, self.focus?);
        if self.granularity == Unit::Character {
            return Some((anchor, focus));
        }
        let (start, end) = (anchor.min(focus), anchor.max(focus));
        Some(match direction {
            Direction::Backward => (end, start),
            Direction::Forward => (start, end),
        })
    }

    /// Where [`Movement::Line`] or [`Movement::LineEdge`] takes `focus`,
    /// with the x and the line end the next key goes on from.
    fn line_move(
        &self,
        texts: &impl SelectionTexts,
        focus: TextPosition,
        movement: Movement,
        forward: bool,
    ) -> (TextPosition, Option<f32>, bool) {
        let caret = caret(texts, focus, self.upstream);
        if movement == Movement::LineEdge {
            return (line_edge(texts, focus, caret, forward), None, forward);
        }
        let x = self.goal_x.unwrap_or(caret.left().0);
        (line_step(texts, focus, caret, x, forward), Some(x), false)
    }

    /// The caret at the selection's focus (a box of no width, line high, in
    /// the texts' coordinates): where a key that extends the selection
    /// leaves it, for the backend to scroll into view. `None` without a
    /// selection.
    pub fn focus_caret(&self, texts: &impl SelectionTexts) -> Option<Bounds<Points>> {
        let focus = self.focus.filter(|f| f.text < texts.len())?;
        Some(caret(texts, focus, self.upstream))
    }

    /// Forgets what a run of keys kept: the x of line moves, the end of a
    /// line the focus was put at.
    fn forget_keys(&mut self) {
        self.goal_x = None;
        self.upstream = false;
    }

    /// The texts changed (new content, texts added or gone): positions are
    /// clamped to what is there, and a selection whose texts are gone, or
    /// say something else up to its ends (another message in the same
    /// view), is cleared. `texts` is the new list.
    pub fn texts_changed(&mut self, texts: &impl SelectionTexts) -> bool {
        match texts.document() {
            Some(document) if self.whole.is_some() => {
                return self.change_document(texts, &document, None, |_, _| {});
            }
            // It got its document, or lost it, under the selection.
            Some(_) => return self.clear(),
            None if self.whole.is_some() => return self.clear(),
            None => {}
        }
        let (Some(mut anchor), Some(mut focus)) = (self.anchor, self.focus) else {
            return false;
        };
        // Each end follows its text by key: texts that came or went before
        // it move its index; a text that is gone clears the selection.
        let find = |key: Option<u64>, at: usize| -> Option<usize> {
            let key = key?;
            if at < texts.len() && texts.key(at) == key {
                return Some(at);
            }
            (0..texts.len()).find(|&i| texts.key(i) == key)
        };
        let (Some(a), Some(f)) = (
            find(self.keys[0], anchor.text),
            find(self.keys[1], focus.text),
        ) else {
            return self.clear();
        };
        let replaced = |i: usize, before: &str| {
            let now = texts.content(i);
            !now.starts_with(before) && !before.starts_with(now)
        };
        if replaced(a, &self.before[0]) || replaced(f, &self.before[1]) {
            return self.clear();
        }
        let moved = a != anchor.text || f != focus.text;
        anchor.text = a;
        focus.text = f;
        self.anchor = Some(anchor);
        self.focus = Some(focus);
        if let Some((u0, u1)) = self.anchor_unit {
            self.anchor_unit = match (find(self.keys[2], u0.text), find(self.keys[3], u1.text)) {
                (Some(i), Some(j)) => Some((
                    TextPosition::new(i, u0.offset),
                    TextPosition::new(j, u1.offset),
                )),
                _ => None,
            };
        }
        let before = self.bounds();
        self.anchor = Some(clamp_position(texts, anchor));
        self.focus = Some(clamp_position(texts, focus));
        self.anchor_unit = self.anchor_unit.and_then(|(a, b)| {
            (a.text < texts.len() && b.text < texts.len())
                .then(|| (clamp_position(texts, a), clamp_position(texts, b)))
        });
        if self.anchor_unit.is_none() {
            self.granularity = Unit::Character;
        }
        self.remember(texts);
        moved || self.bounds() != before
    }

    /// Records the keys of the texts the selection is in, and what they say
    /// up to its ends.
    fn remember(&mut self, texts: &impl SelectionTexts) {
        let key = |p: Option<TextPosition>| {
            p.filter(|p| p.text < texts.len())
                .map(|p| texts.key(p.text))
        };
        self.keys = [
            key(self.anchor),
            key(self.focus),
            key(self.anchor_unit.map(|u| u.0)),
            key(self.anchor_unit.map(|u| u.1)),
        ];
        for (before, end) in self.before.iter_mut().zip([self.anchor, self.focus]) {
            before.clear();
            if let Some(end) = end.filter(|p| p.text < texts.len()) {
                let content = texts.content(end.text);
                before.push_str(&content[..byte_offset(content, end.offset)]);
            }
        }
    }

    /// Where the selection goes: the end a drag moves (`None` without a
    /// selection). A selection drag autoscrolls the scroll views around
    /// its text, innermost first.
    pub fn focus(&self) -> Option<TextPosition> {
        self.focus
    }

    /// The start and the end, in document order (`None` without a
    /// selection).
    pub fn bounds(&self) -> Option<(TextPosition, TextPosition)> {
        let (anchor, focus) = (self.anchor?, self.focus?);
        Some((anchor.min(focus), anchor.max(focus)))
    }

    /// What each text has selected: its index and UTF-16 range, in order,
    /// only non-empty ranges (what the backend highlights).
    pub fn ranges(&self, texts: &impl SelectionTexts) -> Vec<(usize, Range<u32>)> {
        let Some((start, end)) = self.bounds() else {
            return Vec::new();
        };
        if texts.is_empty() || start == end {
            return Vec::new();
        }
        let last = end.text.min(texts.len() - 1);
        (start.text..=last)
            .filter_map(|i| {
                let len = utf16_len(texts.content(i));
                let from = if i == start.text {
                    start.offset.min(len)
                } else {
                    0
                };
                let to = if i == end.text {
                    end.offset.min(len)
                } else {
                    len
                };
                (from < to).then_some((i, from..to))
            })
            .collect()
    }

    /// The selected text, as a copy gives it: each text's selected part
    /// as [`SelectionTexts::copied`] gives it (attachments as their copy
    /// text, hidden runs left out),
    /// a text that continues the one before it
    /// ([`SelectionTexts::continues`]) joined to it with nothing between,
    /// other texts on one row (their frames overlap vertically) joined by a
    /// tab, the others by a line break, or by a blank line when a gap of
    /// at least [`BLOCK_BREAK`] lies between two single-text rows (two
    /// paragraphs, two messages; a table's rows stay a line apart); a text taken from its start gets its marker
    /// ([`SelectionTexts::marker`]) before it. An empty text inside the
    /// selection counts as a text, so a blank line stays in the copy.
    ///
    /// In a [document](SelectionTexts::document), the lines between the
    /// ends, mounted or not, a line break between two.
    pub fn text(&self, texts: &impl SelectionTexts) -> String {
        if let Some(text) = self.document_text(texts) {
            return text;
        }
        let rows = self.rows(texts, |i, range, marker| {
            let mut part = String::new();
            if let Some(marker) = marker {
                part.push_str(marker);
                part.push(' ');
            }
            part.push_str(&texts.copied(i, range));
            part
        });
        let mut out = String::new();
        for (n, (gap, cells)) in rows.iter().enumerate() {
            if n > 0 {
                out.push('\n');
                if block_break(&rows, n, *gap) {
                    out.push('\n');
                }
            }
            out.push_str(&cells.join("\t"));
        }
        out
    }

    /// The selection as an HTML fragment, for the `text/html` flavor of a
    /// copy beside [`Self::text`]: the same parts, rows and markers, each
    /// text's part as [`AttributedText::copied_html`] gives it (bold,
    /// italic and links kept), the rows a blank line apart in [`Self::text`]
    /// in `<p>`s of their own and the others a `<br>` apart. `None` when
    /// nothing selected is bold, italic or a link (a plain copy stays
    /// plain text), or no selected text has runs
    /// ([`SelectionTexts::attributed`]), or part of the selection is in
    /// lines of a [document](SelectionTexts::document) that are not
    /// mounted. Hidden: only the platforms' copy reads it so far.
    #[doc(hidden)]
    pub fn html(&self, texts: &impl SelectionTexts) -> Option<String> {
        if !self.shows_all(texts) {
            return None;
        }
        let mut formatted = false;
        let rows = self.rows(texts, |i, range, marker| {
            let mut part = String::new();
            if let Some(marker) = marker {
                escape_html(&mut part, marker);
                part.push(' ');
            }
            match texts.attributed(i) {
                Some(text) => {
                    let (html, styled) = text.copied_html(range);
                    formatted |= styled;
                    part.push_str(&html);
                }
                None => escape_html(&mut part, &texts.copied(i, range)),
            }
            part
        });
        if !formatted {
            return None;
        }
        let mut out = String::from("<meta charset=\"utf-8\"><p>");
        for (n, (gap, cells)) in rows.iter().enumerate() {
            if n > 0 {
                out.push_str(if block_break(&rows, n, *gap) {
                    "</p><p>"
                } else {
                    "<br>"
                });
            }
            out.push_str(&cells.join("\t"));
        }
        out.push_str("</p>");
        Some(out)
    }

    /// The selection's parts in rows ([`Self::text`]), each row with
    /// whether a block gap lies above it: `part` gives text `i`'s selected
    /// `range`, with the marker before it when the selection takes it from
    /// its start.
    fn rows(
        &self,
        texts: &impl SelectionTexts,
        mut part: impl FnMut(usize, Range<u32>, Option<&str>) -> String,
    ) -> Vec<(bool, Vec<String>)> {
        // Rows of cells, each with whether a block gap lies above it.
        let mut rows: Vec<(bool, Vec<String>)> = Vec::new();
        let mut previous: Option<(usize, Bounds<Points>)> = None;
        let ranges = self.ranges(texts);
        let (Some(&(first, _)), Some(&(last, _))) = (ranges.first(), ranges.last()) else {
            return rows;
        };
        let mut ranges = ranges.into_iter().peekable();
        for i in first..=last {
            // An empty text between the ends (a blank line of code) has
            // nothing to highlight but still takes its line in a copy.
            let range = match ranges.next_if(|&(at, _)| at == i) {
                Some((_, range)) => range,
                None if texts.content(i).is_empty() => 0..0,
                None => continue,
            };
            let frame = texts.frame(i);
            let marker = if range.start == 0 && !range.is_empty() {
                texts.marker(i)
            } else {
                None
            };
            let part = part(i, range, marker);
            match previous {
                Some((before, _)) if before + 1 == i && continues(texts, i) => {
                    if let Some(cell) = rows.last_mut().and_then(|r| r.1.last_mut()) {
                        cell.push_str(&part);
                    }
                }
                Some((_, previous))
                    if previous.top() < frame.bottom() && frame.top() < previous.bottom() =>
                {
                    if let Some(row) = rows.last_mut() {
                        row.1.push(part);
                    }
                }
                Some((_, previous)) => {
                    rows.push((frame.top() - previous.bottom() >= BLOCK_BREAK, vec![part]))
                }
                None => rows.push((false, vec![part])),
            }
            previous = Some((i, frame));
        }
        rows
    }

    /// The box around what is selected in `texts`, in their coordinates:
    /// each text's part of the selection ([`SelectionTexts::range_bounds`])
    /// united. `None` while nothing is selected, or where the texts cannot
    /// place their characters.
    pub fn selected_bounds(&self, texts: &impl SelectionTexts) -> Option<Bounds<Points>> {
        self.ranges(texts)
            .into_iter()
            .filter_map(|(i, range)| texts.range_bounds(i, range))
            .reduce(|a, b| a.union(&b))
    }

    /// Where the selection starts in the copy of all of `texts` (what
    /// [`Self::text`] gives once everything is selected), in UTF-16 code
    /// units: what maps it back to the document the texts show.
    pub fn start_offset(&self, texts: &impl SelectionTexts) -> u32 {
        if let Some(start) = self.document_start(texts) {
            return start;
        }
        self.bounds()
            .map_or(0, |(start, _)| copy_offset(texts, start))
    }

    /// The anchor and the focus, in the order the user made them (a drag
    /// upward has its focus first): each as the key of its text
    /// ([`SelectionTexts::key`], the text's view node) and the UTF-16
    /// offset in it. `None` while nothing is selected. The core turns them
    /// into the list items they are in (`onSelectionChange`'s `anchor` and
    /// `focus`, [`end_fields`]).
    pub fn ends(&self, texts: &impl SelectionTexts) -> Option<[(u64, u32); 2]> {
        if self.is_empty() {
            return None;
        }
        let (anchor, focus) = (self.anchor?, self.focus?);
        (anchor.text < texts.len() && focus.text < texts.len()).then(|| {
            [
                (texts.key(anchor.text), anchor.offset),
                (texts.key(focus.text), focus.offset),
            ]
        })
    }

    /// Puts the anchor at `pos` and selects the unit of `granularity`
    /// around it (nothing for characters).
    fn select_unit(&mut self, texts: &impl SelectionTexts, pos: TextPosition, granularity: Unit) {
        self.granularity = granularity;
        if granularity == Unit::Character {
            self.anchor = Some(pos);
            self.focus = Some(pos);
            self.anchor_unit = None;
        } else {
            let mut unit = unit_at(texts, pos, granularity);
            // Never split a token (notably a URL or path) to select data inside it.
            if granularity == Unit::Token
                && unit.0.text == unit.1.text
                && let Some(range) = texts.detected_data(pos)
                && range.start <= unit.0.offset
                && range.end >= unit.1.offset
            {
                unit = (
                    TextPosition::new(pos.text, range.start),
                    TextPosition::new(pos.text, range.end),
                );
            }
            self.anchor = Some(unit.0);
            self.focus = Some(unit.1);
            self.anchor_unit = Some(unit);
        }
    }

    /// Moves the focus to `pos` by the current granularity: by words or
    /// paragraphs, the anchor's unit stays selected and the focus goes to
    /// the edge of the unit at `pos` that is farther from it.
    fn extend_to(&mut self, texts: &impl SelectionTexts, pos: TextPosition) {
        let Some((unit_start, unit_end)) = self.anchor_unit else {
            self.focus = Some(pos);
            return;
        };
        let (start, end) = unit_at(texts, pos, self.granularity);
        if pos < unit_start {
            self.anchor = Some(unit_end);
            self.focus = Some(start.min(unit_start));
        } else {
            self.anchor = Some(unit_start);
            self.focus = Some(end.max(unit_end));
        }
    }
}

/// Where `pos` is in the copy of all of `texts` (what
/// [`SelectionModel::text`] gives once everything is selected), in UTF-16
/// code units.
pub fn copy_offset(texts: &impl SelectionTexts, pos: TextPosition) -> u32 {
    if texts.is_empty() || (pos.text == 0 && pos.offset == 0) {
        return 0;
    }
    if pos.offset > 0 || pos.text >= texts.len() {
        return copied_utf16_len_up_to(texts, pos, true);
    }
    // The start of a text: where its part begins in a copy up to its end
    // (after the break before it, a line, a blank line or a tab, and
    // before its marker).
    if !texts.content(pos.text).is_empty() {
        return copied_utf16_len_up_to(texts, TextPosition::new(pos.text, u32::MAX), false);
    }
    // An empty text: a line after what comes before it.
    match copied_utf16_len_up_to(texts, pos, true) {
        0 => 0,
        len => len + 1,
    }
}

/// The UTF-16 length of the copy of `texts` from `(0, 0)` up to `to`,
/// matching `utf16_len(&SelectionModel::text)` without building intermediate
/// row vectors or strings. When `include_last_part` is false, the last
/// included text's own part (marker and content) is omitted while keeping
/// the separator before it and its effect on row cell counts.
fn copied_utf16_len_up_to(
    texts: &impl SelectionTexts,
    to: TextPosition,
    include_last_part: bool,
) -> u32 {
    let last_idx = to.text.min(texts.len() - 1);
    let Some(last) = (0..=last_idx)
        .rev()
        .find(|&i| !texts.content(i).is_empty() && (i != to.text || to.offset > 0))
    else {
        return 0;
    };

    let mut total = 0u32;
    let mut previous: Option<(usize, Bounds<Points>)> = None;
    let mut prev_row_cells = 0u32;
    let mut cur_row_cells = 0u32;
    let mut cur_row_gap = false;

    for i in 0..=last {
        let content = texts.content(i);
        let empty = content.is_empty();
        if empty && previous.is_none() {
            continue;
        }
        let frame = texts.frame(i);
        let part_len = if empty || (!include_last_part && i == last) {
            0
        } else {
            let mut len = texts.marker(i).map_or(0, |m| utf16_len(m) + 1);
            len += match texts.attributed(i) {
                Some(text) => {
                    let end = if i == to.text { to.offset } else { u32::MAX };
                    text.copied_utf16_len(0..end)
                }
                None => {
                    let content_len = utf16_len(content);
                    let end = if i == to.text {
                        to.offset.min(content_len)
                    } else {
                        content_len
                    };
                    utf16_len(&texts.copied(i, 0..end))
                }
            };
            len
        };

        match previous {
            Some((before, _)) if before + 1 == i && continues(texts, i) => {
                total += part_len;
            }
            Some((_, prev_frame))
                if prev_frame.top() < frame.bottom() && frame.top() < prev_frame.bottom() =>
            {
                cur_row_cells += 1;
                total += 1 + part_len;
            }
            Some((_, prev_frame)) => {
                if cur_row_gap && cur_row_cells == 1 && prev_row_cells == 1 {
                    total += 1;
                }
                prev_row_cells = cur_row_cells;
                cur_row_cells = 1;
                cur_row_gap = frame.top() - prev_frame.bottom() >= BLOCK_BREAK;
                total += 1 + part_len;
            }
            None => {
                prev_row_cells = 0;
                cur_row_cells = 1;
                cur_row_gap = false;
                total += part_len;
            }
        }
        previous = Some((i, frame));
    }

    if cur_row_gap && cur_row_cells == 1 && prev_row_cells == 1 {
        total += 1;
    }
    total
}

/// The payload keys of a selectable view's `onSelectionChange` that carry
/// [`SelectionModel::ends`] from a platform to the core: the anchor's and
/// the focus's text node and the UTF-16 offset in it. The core replaces
/// them with the list items they are in (`Core::name_selection_ends`).
/// Hidden: a backend's wire to the core, which [`end_fields`] writes.
#[doc(hidden)]
pub const END_FIELDS: [(&str, &str); 2] = [
    ("anchorNode", "anchorNodeOffset"),
    ("focusNode", "focusNodeOffset"),
];

/// [`SelectionModel::ends`] as the fields of a platform's
/// `onSelectionChange` payload ([`END_FIELDS`]).
#[doc(hidden)]
pub fn end_fields(ends: [(u64, u32); 2]) -> [(&'static str, crate::PayloadValue); 4] {
    let number = |n: u64| crate::PayloadValue::Number(n as f64);
    let [(anchor, anchor_offset), (focus, focus_offset)] = END_FIELDS;
    let [(a, a_at), (f, f_at)] = ends;
    [
        (anchor, number(a)),
        (anchor_offset, number(u64::from(a_at))),
        (focus, number(f)),
        (focus_offset, number(u64::from(f_at))),
    ]
}

/// The payload keys of an end as listeners take it: the item's key and the
/// offset in the copy of the item
/// ([`crate::element::TextSelectionEvent::anchor`]). `tests/compat/`
/// reports events with these keys, so the compatibility record freezes
/// them as it freezes the keys of the other events.
#[doc(hidden)]
pub const ITEM_FIELDS: [(&str, &str); 2] =
    [("anchorKey", "anchorOffset"), ("focusKey", "focusOffset")];

/// What the app's runtime calls a row of a virtual list: the key a
/// selection's end names the row's item by (`onSelectionChange`'s `anchor`
/// and `focus`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ListItemKey {
    /// The item's key, as the list names its items (a TSX `List`'s
    /// `keyExtractor`, else the item's `key` or `id`, else its index).
    Named(String),
    /// The list is not the runtime's (a Rust component's `list`):
    /// a list around it may name the item, else the row goes by its index.
    NotMine,
    /// The list is the runtime's but has no key for the row: its
    /// `keyExtractor` threw (reported as the runtime reports exceptions)
    /// or gave neither a string nor a number, or the row is past its
    /// items. The end is left out rather than named by a guess.
    Failed,
}

/// U+FFFC, which stands for an attachment in a text's content.
const OBJECT_REPLACEMENT: char = '\u{FFFC}';

/// A tree of views a backend lists a selectable view's texts from
/// ([`list_texts`]): the views the platform shows, or the core's nodes
/// (the texts of a list item, for `onSelectionChange`'s ends), so both
/// list them alike.
pub trait TextTree {
    /// A view.
    type View: Clone;

    /// Whether `view` is hidden: it and its subtree take no part.
    fn hidden(&self, view: &Self::View) -> bool;

    /// `view`'s text, when it draws one: its content and its content box
    /// in `view`'s coordinates.
    fn text(&self, view: &Self::View) -> Option<(Arc<AttributedText>, Bounds<Points>)>;

    /// `view`'s children in mount order, each with its frame in `view`'s
    /// content (before `view` scrolls it).
    fn children(&self, view: &Self::View, out: &mut Vec<(Self::View, Bounds<Points>)>);

    /// How `view` moves its content: its scroll offset (in the content's
    /// points) and zoom. None and 1 by default.
    fn content_offset(&self, view: &Self::View) -> (Point<Points>, f32) {
        let _ = view;
        (Point::default(), 1.0)
    }

    /// Horizontal auto margins `(left, right)` expanding `view`'s selection
    /// hit box in its own coordinates. Zero by default.
    #[doc(hidden)]
    fn selection_margins(&self, view: &Self::View) -> (Points, Points) {
        let _ = view;
        (Points::ZERO, Points::ZERO)
    }
}

/// Expands a text's content box horizontally by its auto margins
/// `(left, right)`.
#[doc(hidden)]
pub fn expand_hit_frame(frame: Bounds<Points>, margins: (Points, Points)) -> Bounds<Points> {
    let left = margins.0.max(Points::ZERO);
    let right = margins.1.max(Points::ZERO);
    if left == Points::ZERO && right == Points::ZERO {
        return frame;
    }
    Bounds::new(
        point(frame.origin.x - left, frame.origin.y),
        size(frame.size.width + left + right, frame.size.height),
    )
}

/// A text [`list_texts`] listed.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ListedText<V> {
    /// Its view.
    pub view: V,
    /// Its content.
    pub text: Arc<AttributedText>,
    /// Where its view's top left is in the root.
    pub origin: Point<Points>,
    /// The zoom it shows at there (of the scroll views around it).
    pub zoom: f32,
    /// Its content box in the root's coordinates ([`SelectionTexts::frame`]).
    pub frame: Bounds<Points>,
    /// Its hit box for pointer selection in the root's coordinates
    /// ([`SelectionTexts::hit_frame`]).
    #[doc(hidden)]
    pub hit_frame: Bounds<Points>,
    /// The list marker beside it ([`marker_of`], [`SelectionTexts::marker`]).
    pub marker: Option<String>,
}

/// The texts of `root`'s subtree that take part in a selection, in document
/// order: the subtree depth first, each view's children in reading order
/// ([`reading_order`]: a virtual list's recycled cells by their tops);
/// hidden views with their subtrees and texts kept out (`selectable={false}`)
/// left out, the latter maybe the marker of the next. Frames are in
/// `root`'s coordinates, the scroll offsets and zooms of the views between
/// applied.
pub fn list_texts<T: TextTree>(tree: &T, root: &T::View) -> Vec<ListedText<T::View>> {
    fn walk<T: TextTree>(
        tree: &T,
        view: &T::View,
        origin: Point<Points>,
        zoom: f32,
        out: &mut Vec<ListedText<T::View>>,
        chrome: &mut Option<(String, Bounds<Points>)>,
    ) {
        if tree.hidden(view) {
            return;
        }
        if let Some((text, content)) = tree.text(view) {
            let frame = Bounds::new(
                point(
                    origin.x + content.origin.x * zoom,
                    origin.y + content.origin.y * zoom,
                ),
                size(content.size.width * zoom, content.size.height * zoom),
            );
            if text.selectable == Some(false) {
                // A list marker, maybe: the next text's copy starts with it.
                *chrome = Some((text.text.clone(), frame));
            } else {
                let marker = marker_of(chrome.take().as_ref(), frame);
                let (left, right) = tree.selection_margins(view);
                let hit_frame = expand_hit_frame(frame, (left * zoom, right * zoom));
                out.push(ListedText {
                    view: view.clone(),
                    text,
                    origin,
                    zoom,
                    frame,
                    hit_frame,
                    marker,
                });
            }
        }
        let (offset, own_zoom) = tree.content_offset(view);
        let inner = zoom * own_zoom;
        let mut children = Vec::new();
        tree.children(view, &mut children);
        let start = out.len();
        let mut runs = Vec::with_capacity(children.len());
        for (child, frame) in children {
            let at = point(
                origin.x + (frame.origin.x - offset.x) * inner,
                origin.y + (frame.origin.y - offset.y) * inner,
            );
            let from = out.len();
            walk(tree, &child, at, inner, out, chrome);
            runs.push((frame, from..out.len()));
        }
        if let Some(order) = reading_order(&runs) {
            reorder(out, start, &order);
        }
    }
    let mut out = Vec::new();
    walk(tree, root, Point::default(), 1.0, &mut out, &mut None);
    out
}

/// The order of the texts a backend listed child by child, in mount order:
/// `runs` are the children's frames (in their parent) and the ranges of
/// texts each added. The children with texts go by their tops when they
/// stack (no two share a row): a virtual list's cells, which recycling
/// leaves in mount order rather than their items'. Otherwise (a row, an
/// overlay) mount order stands. Children without texts never count: a
/// spare cell left where it was may overlap the shown ones. `None` when
/// the order stays; else the texts' indices in their new order, from the
/// first run's start.
pub fn reading_order(runs: &[(Bounds<Points>, Range<usize>)]) -> Option<Vec<usize>> {
    // Zero-allocation O(N) fast path:
    // - If two adjacent non-empty runs share a row (overlap vertically),
    //   they do not stack and mount order stands immediately.
    // - If every non-empty run has `top <= bottom` and sits at or below the
    //   previous run's bottom, all pairs are non-overlapping and already in
    //   reading order.
    let mut prev: Option<(Points, Points)> = None;
    let mut non_empty = 0usize;
    let mut in_order = true;
    let mut all_valid = true;
    for (frame, range) in runs {
        if range.is_empty() {
            continue;
        }
        non_empty += 1;
        let top = frame.top();
        let bottom = frame.bottom();
        all_valid &= top <= bottom;
        if let Some((prev_top, prev_bottom)) = prev {
            if prev_bottom <= top {
                // Non-overlapping and already in reading order.
            } else if bottom <= prev_top {
                in_order = false;
            } else {
                return None;
            }
        }
        prev = Some((top, bottom));
    }
    if non_empty <= 1 || (in_order && all_valid) {
        return None;
    }

    let mut order: Vec<usize> = Vec::with_capacity(non_empty);
    let mut total_texts = 0usize;
    for (i, (_, r)) in runs.iter().enumerate() {
        if !r.is_empty() {
            order.push(i);
            total_texts += r.len();
        }
    }

    if !all_valid {
        // Degenerate frames (NaN or negative height): fall back to the exact
        // pairwise check so semantics match unconditionally.
        let stacked = order.iter().enumerate().all(|(i, &ai)| {
            let a = runs[ai].0;
            order[i + 1..].iter().all(|&bi| {
                let b = runs[bi].0;
                a.bottom() <= b.top() || b.bottom() <= a.top()
            })
        });
        if !stacked {
            return None;
        }
        order.sort_by(|&a, &b| {
            runs[a]
                .0
                .top()
                .partial_cmp(&runs[b].0.top())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    } else {
        // Stable sort by `top` in O(M log M), then verify in O(M) that no two
        // runs overlap vertically (at most one positive-height run per `top`,
        // and each group's max bottom <= the next group's `top`).
        order.sort_by(|&a, &b| {
            runs[a]
                .0
                .top()
                .partial_cmp(&runs[b].0.top())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let first = runs[order[0]].0;
        let mut cur_top = first.top();
        let mut max_bottom = first.bottom();
        for &idx in &order[1..] {
            let f = runs[idx].0;
            let top = f.top();
            let bottom = f.bottom();
            if top == cur_top {
                if bottom > cur_top {
                    if max_bottom > cur_top {
                        return None;
                    }
                    max_bottom = bottom;
                }
            } else {
                if max_bottom > top {
                    return None;
                }
                cur_top = top;
                max_bottom = bottom;
            }
        }
    }

    if order.windows(2).all(|w| w[0] < w[1]) {
        return None;
    }
    let mut out = Vec::with_capacity(total_texts);
    for i in order {
        out.extend(runs[i].1.clone());
    }
    Some(out)
}

/// Puts the items from `start` that `order` lists ([`reading_order`]'s
/// indices) in that order. The items after them stay where they are: Android
/// lists every text before it orders the first group.
pub fn reorder<T>(items: &mut Vec<T>, start: usize, order: &[usize]) {
    let mut taken: Vec<Option<T>> = items.drain(start..start + order.len()).map(Some).collect();
    items.splice(
        start..start,
        order.iter().filter_map(|&i| taken[i - start].take()),
    );
}

/// The virtual list rows a selection keeps rendered: the nodes of the
/// texts at its ends, which the backend hands the engine
/// (`EngineControl::keep_rendered`) so that scrolling away does not
/// recycle them. Tracks what was last handed over.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeptRows(Vec<u64>);

impl KeptRows {
    /// The nodes to keep when they changed since the last call (none: the
    /// selection is gone), else `None`.
    pub fn changed(&mut self, model: &SelectionModel) -> Option<Vec<u64>> {
        let mut keys: Vec<u64> = if model.anchor.is_some() {
            model.keys.iter().flatten().copied().collect()
        } else {
            Vec::new()
        };
        keys.sort_unstable();
        keys.dedup();
        (keys != self.0).then(|| {
            self.0 = keys.clone();
            keys
        })
    }
    /// Lets go of every row (the selection's area is gone): an empty list
    /// when some were kept, else `None`.
    pub fn release(&mut self) -> Option<Vec<u64>> {
        (!self.0.is_empty()).then(|| {
            self.0.clear();
            Vec::new()
        })
    }
}

/// The color a selection's highlight is drawn in, from `selectionColor`
/// (or the platform's accent where it sets none). A color with an alpha of
/// its own, any alpha below 1, is the highlight as the app wrote it
/// (`selection:bg-primary/20`, as CSS's `::selection` draws it); only a
/// fully opaque one is a tint, drawn at `tint` (each platform's system
/// highlight: about 30% on the desktops), so an accent that also colors the
/// handles and the caret keeps the text behind it readable. The line is
/// exact, as WebKit draws `::selection`: a threshold would turn an alpha the
/// app chose into another. Every platform that draws the highlight itself
/// follows this, so one color looks the same everywhere; apps do not call
/// it.
#[doc(hidden)]
pub fn highlight_color(color: Color, tint: Percentage) -> Color {
    if color.0 & 0xff == 0xff {
        color.with_alpha(tint.0)
    } else {
        color
    }
}

/// The color a selection's handles (on the phones) are drawn in, from
/// `selectionColor` (or the platform's accent): the color made opaque.
/// A translucent color is the highlight as written ([`highlight_color`]),
/// but a handle is a control the finger has to find, as solid as the
/// system's own, so `selection:bg-primary/20` gives primary handles. A
/// transparent color stays transparent: apps set one to show no selection
/// of the platform's (a code field that draws its own), and the handles
/// go with the highlight. Every platform that colors the handles follows
/// this; apps do not call it.
#[doc(hidden)]
pub fn handle_color(color: Color) -> Color {
    if color.0 & 0xff == 0 {
        color
    } else {
        Color(color.0 | 0xff)
    }
}

/// How far a selection drag scrolls a scroll view per 16 ms tick (points,
/// negative toward its start) with the pointer `at` along the view's axis
/// (its coordinates; `extent` long), 0 away from the edges. It starts
/// [`AUTOSCROLL_INSIDE`] inside an edge, as a maximized window leaves the
/// pointer little room past it, and speeds up linearly from
/// [`AUTOSCROLL_MIN`] to [`AUTOSCROLL_MAX`] over [`AUTOSCROLL_RAMP`] from
/// there outward.
pub fn autoscroll_step(at: Points, extent: Points) -> Points {
    let into = if at < AUTOSCROLL_INSIDE {
        at - AUTOSCROLL_INSIDE
    } else if at > extent - AUTOSCROLL_INSIDE {
        at - (extent - AUTOSCROLL_INSIDE)
    } else {
        return Points(0.0);
    };
    let t = (into.0.abs() / AUTOSCROLL_RAMP.0).min(1.0);
    Points(into.0.signum() * (AUTOSCROLL_MIN.0 + t * (AUTOSCROLL_MAX.0 - AUTOSCROLL_MIN.0)))
}

/// How far inside an edge a selection drag starts scrolling ([`autoscroll_step`]).
pub const AUTOSCROLL_INSIDE: Points = Points(16.0);
/// Its step per tick where it starts.
pub const AUTOSCROLL_MIN: Points = Points(12.0);
/// Its largest step per tick, [`AUTOSCROLL_RAMP`] from where it starts on.
pub const AUTOSCROLL_MAX: Points = Points(64.0);
/// How far from where it starts it reaches [`AUTOSCROLL_MAX`].
pub const AUTOSCROLL_RAMP: Points = Points(96.0);

/// How far a text may stand above or below another on the same line (a
/// smaller or larger font beside it) for [`hit`] to take it as part of
/// that line.
const LINE_SLACK: Points = Points(2.0);

/// The position under `point` ([module docs](self): the hit-testing rule),
/// `None` without texts.
fn hit(texts: &impl SelectionTexts, point: Point<Points>) -> Option<TextPosition> {
    let count = texts.len();
    if count == 0 {
        return None;
    }
    let at = |i: usize| {
        let frame = texts.frame(i);
        let clamped = Point::new(
            point.x.clamp(frame.left(), frame.right().max(frame.left())),
            point.y.clamp(frame.top(), frame.bottom().max(frame.top())),
        );
        let pos = clamp_position(texts, TextPosition::new(i, texts.offset_at(i, clamped)));
        // A text the next one continues (a long line's wrapped part) ends in
        // the whitespace it wrapped at, which the platforms leave out of its
        // box (it hangs past the edge, as a browser's does): past the box's
        // end that whitespace is taken too, as on any line, so the selection
        // runs up to the next part with nothing left out between them.
        if point.x > frame.right() && continues(texts, i + 1) {
            let content = texts.content(i);
            let rest = &content[byte_offset(content, pos.offset)..];
            if !rest.is_empty() && rest.chars().all(|c| c.is_whitespace() && c != '\n') {
                return TextPosition::new(i, utf16_len(content));
            }
        }
        pos
    };
    let end_of = |i: usize| TextPosition::new(i, utf16_len(texts.content(i)));
    let start_of = |i: usize| TextPosition::new(i, 0);
    let h_dist = |frame: Bounds<Points>| {
        if point.x < frame.left() {
            frame.left() - point.x
        } else if point.x > frame.right() {
            point.x - frame.right()
        } else {
            Points::ZERO
        }
    };
    let v_dist = |frame: Bounds<Points>| {
        if point.y < frame.top() {
            frame.top() - point.y
        } else if point.y > frame.bottom() {
            point.y - frame.bottom()
        } else {
            Points::ZERO
        }
    };
    let h_overlaps =
        |a: Bounds<Points>, b: Bounds<Points>| a.left() < b.right() && b.left() < a.right();

    // 1. Inside a text's own frame first, then inside an expanded auto-margin
    // hit box: topmost (last in paint order) wins on own frames, and inside a
    // margin box the nearest text whose own frame overlaps that box wins so an
    // empty margin never steals hits beside an overlapping text.
    if let Some(i) = (0..count)
        .rfind(|&i| texts.frame(i).contains(&point))
        .or_else(|| {
            let i = (0..count).rfind(|&i| texts.hit_frame(i).contains(&point))?;
            let area = texts.hit_frame(i);
            (0..count)
                .filter(|&j| {
                    let f = texts.frame(j);
                    h_overlaps(f, area) && f.top() < area.bottom() && area.top() < f.bottom()
                })
                .min_by(|&a, &b| {
                    let dist = |i| (h_dist(texts.frame(i)) + v_dist(texts.frame(i))).0;
                    dist(a).total_cmp(&dist(b))
                })
                .or(Some(i))
        })
    {
        return Some(at(i));
    }

    // 2. Nearest texts above and below `point` in `point.x`'s column.
    //    First check texts whose horizontal span covers `point.x`; when
    //    `point` sits in a margin or beside shorter lines, anchor on the
    //    horizontally nearest non-empty-width text (ties broken vertically).
    let mut col_above: Option<(usize, Points)> = None;
    let mut col_below: Option<(usize, Points)> = None;
    let mut any_covering_x = false;
    for i in 0..count {
        let frame = texts.hit_frame(i);
        if h_dist(frame) != Points::ZERO {
            continue;
        }
        any_covering_x = true;
        if frame.bottom() <= point.y {
            let d = point.y - frame.bottom();
            if col_above.is_none_or(|(_, best)| d <= best) {
                col_above = Some((i, d));
            }
        }
        if frame.top() > point.y {
            let d = frame.top() - point.y;
            if col_below.is_none_or(|(_, best)| d < best) {
                col_below = Some((i, d));
            }
        }
    }
    let nearest_in_column = |anchor: Bounds<Points>, above: bool, base: Option<(usize, Points)>| {
        let mut best = base;
        for i in 0..count {
            let frame = texts.hit_frame(i);
            if !h_overlaps(frame, anchor) {
                continue;
            }
            if above && frame.bottom() <= point.y {
                let d = point.y - frame.bottom();
                if best.is_none_or(|(bi, b)| {
                    d < b || (d == b && h_dist(frame) <= h_dist(texts.hit_frame(bi)))
                }) {
                    best = Some((i, d));
                }
            } else if !above && frame.top() > point.y {
                let d = frame.top() - point.y;
                if best.is_none_or(|(bi, b)| {
                    d < b || (d == b && h_dist(frame) < h_dist(texts.hit_frame(bi)))
                }) {
                    best = Some((i, d));
                }
            }
        }
        best
    };
    let refine_covering = |anchor_idx: usize,
                           other_idx: Option<usize>,
                           above: bool,
                           base: Option<(usize, Points)>| {
        let anchor = texts.hit_frame(anchor_idx);
        let restrict = other_idx
            .map(|o| texts.hit_frame(o))
            .filter(|o| o.size.width < anchor.size.width && h_overlaps(*o, anchor));
        // Among texts overlapping `anchor` that sit closer vertically than
        // `base` (and stay within any narrower opposite-side column), pick the
        // horizontally nearest one first so a full-width header/footer cannot
        // pull in a closer text from a disjoint sibling column.
        let sub_anchor = (0..count)
            .filter(|&i| {
                let frame = texts.hit_frame(i);
                if frame.size.width <= Points::ZERO || !h_overlaps(frame, anchor) {
                    return false;
                }
                if let Some(r) = restrict
                    && !h_overlaps(frame, r)
                {
                    return false;
                }
                if above {
                    frame.bottom() <= point.y
                        && base.is_none_or(|(_, b)| point.y - frame.bottom() < b)
                } else {
                    frame.top() > point.y && base.is_none_or(|(_, b)| frame.top() - point.y < b)
                }
            })
            .min_by(|&a, &b| {
                let (fa, fb) = (texts.hit_frame(a), texts.hit_frame(b));
                h_dist(fa)
                    .partial_cmp(&h_dist(fb))
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| {
                        v_dist(fa)
                            .partial_cmp(&v_dist(fb))
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .then_with(|| if above { b.cmp(&a) } else { a.cmp(&b) })
            });
        match sub_anchor {
            Some(sub) => nearest_in_column(texts.hit_frame(sub), above, base),
            None => base,
        }
    };
    if any_covering_x {
        // A shorter line in the same column may sit closer vertically than a
        // wider text that covered `point.x` (e.g. a short last paragraph under
        // a wide one, or a short heading above a wide paragraph).
        let (orig_above, orig_below) = (col_above, col_below);
        if let Some((a, _)) = orig_above {
            col_above = refine_covering(a, orig_below.map(|(b, _)| b), true, orig_above);
        }
        if let Some((b, _)) = orig_below {
            col_below = refine_covering(b, col_above.map(|(a, _)| a), false, orig_below);
        } else if let Some((a, _)) = col_above {
            col_below = refine_covering(a, None, false, None);
        }
        if orig_above.is_none()
            && let Some((b, _)) = col_below
        {
            col_above = refine_covering(b, None, true, None);
        }
    } else if let Some(anchor) = (0..count)
        .filter(|&i| texts.hit_frame(i).size.width > Points::ZERO)
        .min_by(|&a, &b| {
            let (fa, fb) = (texts.hit_frame(a), texts.hit_frame(b));
            h_dist(fa)
                .partial_cmp(&h_dist(fb))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    v_dist(fa)
                        .partial_cmp(&v_dist(fb))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        })
    {
        let anchor_frame = texts.hit_frame(anchor);
        col_above = nearest_in_column(anchor_frame, true, None);
        col_below = nearest_in_column(anchor_frame, false, None);
    }

    // 3. The texts on the point's row: the horizontally nearest.
    let mut nearest: Option<(usize, Points)> = None;
    // Where the row ends: the bottom of its tallest text.
    let mut row_bottom = Points::ZERO;
    for i in 0..count {
        let frame = texts.hit_frame(i);
        if point.y >= frame.top() && point.y < frame.bottom() {
            row_bottom = row_bottom.max(frame.bottom());
            let distance = h_dist(frame);
            if nearest.is_none_or(|(_, best)| distance < best) {
                nearest = Some((i, distance));
            }
        }
    }
    if let Some((i, row_h_dist)) = nearest {
        let row_frame = texts.hit_frame(i);
        // Whether text `a` is the tail of the line just above the point's
        // row rather than a column of its own: it sits on one line with a
        // text above the point that is in the row's column (a key-value
        // list's `1,891.5 - 3,026  Physical` over a shorter
        // `105 - 592.5  Lightning`). Past the end of the shorter row, the
        // point is on that row, as a browser hit-tests the row's line box.
        let tail_of_line_above = |a: usize| {
            let af = texts.hit_frame(a);
            // The bottom of the line above the row, in the row's column.
            let line_above = (0..count)
                .map(|q| texts.hit_frame(q))
                .filter(|qf| h_overlaps(*qf, row_frame) && qf.bottom() <= row_frame.top())
                .map(|qf| qf.bottom())
                .reduce(Points::max);
            line_above.is_some_and(|bottom| {
                (0..count).any(|p| {
                    let pf = texts.hit_frame(p);
                    p != a
                        && pf.bottom() == bottom
                        && h_overlaps(pf, row_frame)
                        && af.top() >= pf.top() - LINE_SLACK
                        && af.bottom() <= pf.bottom() + LINE_SLACK
                })
            })
        };
        // When `point` sits below a text in a closer, horizontally disjoint
        // column, stay in that column instead of jumping sideways across
        // columns (gaps in a left column, card margins, space below a shorter
        // right sidebar, or blank space in a 1-line table cell beside a
        // wrapped sibling cell).
        if let Some((a, to_above)) = col_above
            && !h_overlaps(texts.hit_frame(a), row_frame)
            && h_dist(texts.hit_frame(a)) < row_h_dist
            && !tail_of_line_above(a)
        {
            return Some(match col_below {
                // A text starting past the row's end is the next row's (a
                // table row a wrapped cell makes taller): the point is
                // still on its own row.
                Some((b, to_below))
                    if to_below < to_above
                        && h_dist(texts.hit_frame(b)) < row_h_dist
                        && texts.hit_frame(b).top() < row_bottom =>
                {
                    start_of(b)
                }
                _ => end_of(a),
            });
        }
        return Some(at(i));
    }

    // 4. Between rows, above all, or below all.
    if (0..count).all(|i| texts.hit_frame(i).bottom() > point.y) {
        return Some(start_of(0));
    }
    let below_all = (0..count).all(|i| texts.hit_frame(i).bottom() <= point.y);
    // Below and beside every text, in no text's column: the end, as a
    // browser's pointer past the end of a page's content selects to its end.
    if below_all && !any_covering_x {
        return Some(end_of(count - 1));
    }
    let v_overlaps =
        |a: Bounds<Points>, b: Bounds<Points>| a.top() < b.bottom() && b.top() < a.bottom();
    match (col_above, col_below) {
        (Some((a, to_above)), Some((b, to_below))) => {
            return Some(if to_above <= to_below {
                end_of(a)
            } else {
                start_of(b)
            });
        }
        (Some((a, _)), None) => {
            // Below every text in the area: if `a` shares the bottom row with
            // later sibling cells (e.g. a multi-column table), reach the end
            // of that row instead of truncating at column 1.
            let target = if below_all {
                let af = texts.hit_frame(a);
                (a..count)
                    .rev()
                    .find(|&i| v_overlaps(texts.hit_frame(i), af))
                    .unwrap_or(a)
            } else {
                a
            };
            return Some(end_of(target));
        }
        (None, Some((b, _))) => return Some(start_of(b)),
        (None, None) => {}
    }

    // Fallback when only zero-width or zero-height frames exist.
    let above = (0..count)
        .rev()
        .find(|&i| texts.hit_frame(i).bottom() <= point.y);
    let below = (0..count).find(|&i| texts.hit_frame(i).top() > point.y);
    Some(match (above, below) {
        (Some(a), Some(b)) => {
            let to_above = point.y - texts.hit_frame(a).bottom();
            let to_below = texts.hit_frame(b).top() - point.y;
            if to_above <= to_below {
                end_of(a)
            } else {
                start_of(b)
            }
        }
        (Some(a), None) => end_of(a),
        (None, Some(b)) => start_of(b),
        (None, None) => end_of(count - 1),
    })
}

/// The unit of `granularity` around `pos`: its word or its whole text.
fn unit_at(
    texts: &impl SelectionTexts,
    pos: TextPosition,
    granularity: Unit,
) -> (TextPosition, TextPosition) {
    let content = texts.content(pos.text);
    match granularity {
        Unit::Character => (pos, pos),
        Unit::Word | Unit::Token => {
            // The word is found in the line the text is part of (it, the
            // texts it continues and those that continue it, joined as a
            // copy joins them): a word a wrap cut, or a token whose parts
            // are texts of their own, runs on into the parts around it.
            let (first, last) = line_of(texts, pos.text);
            if first == last {
                let mut at = pos.offset;
                if pos.offset > 0 && pos.offset == utf16_len(content) {
                    let before = content.chars().next_back().map_or(0, char::len_utf16);
                    at -= before as u32;
                }
                let range = word_range(content, at, granularity == Unit::Token);
                if range.is_empty() {
                    return (pos, pos);
                }
                return (
                    TextPosition::new(pos.text, range.start),
                    TextPosition::new(pos.text, range.end),
                );
            }
            let total_bytes: usize = (first..=last).map(|i| texts.content(i).len()).sum();
            let mut line = String::with_capacity(total_bytes);
            let mut starts = Vec::with_capacity(last - first + 1);
            let mut total = 0u32;
            let mut content_len = 0u32;
            for i in first..=last {
                starts.push(total);
                let part = texts.content(i);
                let part_len = utf16_len(part);
                if i == pos.text {
                    content_len = part_len;
                }
                total += part_len;
                line.push_str(part);
            }
            let mut at = starts[pos.text - first] + pos.offset;
            // At a text's end, the character before it, as in a text alone.
            if pos.offset > 0 && pos.offset == content_len {
                let before = content.chars().next_back().map_or(0, char::len_utf16);
                at -= before as u32;
            }
            let range = word_range(&line, at, granularity == Unit::Token);
            if range.is_empty() {
                return (pos, pos);
            }
            // The start in the text its first character is in, the end in
            // the text its last character is in.
            let start_text = starts.partition_point(|&s| s <= range.start) - 1;
            let end_text = starts.partition_point(|&s| s < range.end) - 1;
            (
                TextPosition::new(first + start_text, range.start - starts[start_text]),
                TextPosition::new(first + end_text, range.end - starts[end_text]),
            )
        }
        // The whole line: the text and the texts it continues and that
        // continue it.
        Unit::Paragraph => {
            let (first, last) = line_of(texts, pos.text);
            (
                TextPosition::new(first, 0),
                TextPosition::new(last, utf16_len(texts.content(last))),
            )
        }
    }
}

/// The vertical gap between two texts from which a copy puts a blank line
/// between them, as between two paragraphs: wider than the spacing of a
/// list's items or a text's lines, narrower than a paragraph's.
pub const BLOCK_BREAK: Points = Points(8.0);

/// The marker of a text whose frame is `frame`, given the last text that
/// selection leaves out before it (`chrome`, its content and frame): that
/// text when it is a short marker drawn on the text's first row, to its
/// left (a list item's `•`, `2.` or `a)`). A backend listing an area's
/// texts calls it with the unselectable text it passed last.
pub fn marker_of(
    chrome: Option<&(String, Bounds<Points>)>,
    frame: Bounds<Points>,
) -> Option<String> {
    let (text, at) = chrome?;
    let text = text.trim();
    let short = !text.is_empty() && text.chars().count() <= 4 && !text.contains('\n');
    let beside = at.right() <= frame.left() + Points(1.0)
        && at.top() < frame.top() + Points(24.0)
        && frame.top() < at.bottom();
    (short && beside).then(|| text.to_string())
}

/// Whether row `n` of a copy's [`SelectionModel::rows`] starts a new block
/// (a blank line before it): a block gap lies above it (`gap`) and it and
/// the row before are single texts. A table's rows stay a line apart.
fn block_break(rows: &[(bool, Vec<String>)], n: usize, gap: bool) -> bool {
    gap && rows[n].1.len() == 1 && rows[n - 1].1.len() == 1
}

/// Whether text `i` continues the text before it (never the first).
fn continues(texts: &impl SelectionTexts, i: usize) -> bool {
    i > 0 && i < texts.len() && texts.continues(i)
}

/// The first and last texts of the line text `i` is part of: it, the
/// texts it continues and the texts that continue it.
fn line_of(texts: &impl SelectionTexts, i: usize) -> (usize, usize) {
    let mut first = i;
    while continues(texts, first) {
        first -= 1;
    }
    let mut last = i;
    while last + 1 < texts.len() && continues(texts, last + 1) {
        last += 1;
    }
    (first, last)
}

/// The offsets of `text` a caret can stop at (UTF-16): between clusters,
/// not inside a pair of surrogates, before a combining mark, around a
/// zero-width joiner, before a variation selector, skin tone or tag, or in
/// a flag's pair of regional indicators. Its start and end included.
fn caret_stops(text: &str) -> Vec<u32> {
    let mut stops = vec![0];
    let mut at = 0u32;
    let mut previous: Option<char> = None;
    // Regional indicators in the cluster so far.
    let mut flags = 0;
    for c in text.chars() {
        let regional = matches!(c, '\u{1F1E6}'..='\u{1F1FF}');
        let joins = at > 0
            && (is_combining_mark(c)
                || previous == Some('\u{200D}')
                || matches!(c,
                    '\u{FE00}'..='\u{FE0F}'
                    | '\u{1F3FB}'..='\u{1F3FF}'
                    | '\u{E0020}'..='\u{E007F}'
                    | '\u{E0100}'..='\u{E01EF}')
                || (regional && flags == 1)
                || (c == '\n' && previous == Some('\r')));
        if !joins && at > 0 {
            stops.push(at);
            flags = 0;
        }
        if regional {
            flags += 1;
        }
        at += c.len_utf16() as u32;
        previous = Some(c);
    }
    if at > 0 {
        stops.push(at);
    }
    stops
}

/// The position one character from `pos` towards the end (`forward`) or
/// the start. From a text's end it goes to the next text's start, a line
/// break of its own, or one character into it when it continues the text
/// (where nothing comes between the two).
fn step(texts: &impl SelectionTexts, pos: TextPosition, forward: bool) -> TextPosition {
    let stops = caret_stops(texts.content(pos.text));
    let len = stops.last().copied().unwrap_or(0);
    if forward {
        if pos.offset < len {
            let next = stops.iter().copied().find(|&s| s > pos.offset);
            return TextPosition::new(pos.text, next.unwrap_or(len));
        }
        if pos.text + 1 >= texts.len() {
            return pos;
        }
        let next = TextPosition::new(pos.text + 1, 0);
        if continues(texts, next.text) {
            step(texts, next, true)
        } else {
            next
        }
    } else {
        if pos.offset > 0 {
            let before = stops.iter().copied().rev().find(|&s| s < pos.offset);
            return TextPosition::new(pos.text, before.unwrap_or(0));
        }
        if pos.text == 0 {
            return pos;
        }
        let end = TextPosition::new(pos.text - 1, utf16_len(texts.content(pos.text - 1)));
        if continues(texts, pos.text) {
            step(texts, end, false)
        } else {
            end
        }
    }
}

/// The character after `pos` (`forward`) or before it, and the position on
/// its other side: a line break between two texts unless the second
/// continues the first. `None` at the end or the start of the texts.
/// [`word_step`]'s walk before it carried its byte index; the tests
/// check the walk against it.
#[cfg(test)]
fn char_beside(
    texts: &impl SelectionTexts,
    pos: TextPosition,
    forward: bool,
) -> Option<(char, TextPosition)> {
    let content = texts.content(pos.text);
    let len = utf16_len(content);
    let inside = if forward {
        pos.offset < len
    } else {
        pos.offset > 0
    };
    if inside {
        let at = byte_offset(content, pos.offset);
        let c = if forward {
            content[at..].chars().next()
        } else {
            content[..at].chars().next_back()
        }?;
        let width = c.len_utf16() as u32;
        let offset = if forward {
            pos.offset + width
        } else {
            pos.offset - width
        };
        return Some((c, TextPosition::new(pos.text, offset)));
    }
    let to = if forward {
        (pos.text + 1 < texts.len()).then(|| TextPosition::new(pos.text + 1, 0))?
    } else {
        let i = pos.text.checked_sub(1)?;
        TextPosition::new(i, utf16_len(texts.content(i)))
    };
    let joined = continues(texts, if forward { to.text } else { pos.text });
    if joined {
        char_beside(texts, to, forward)
    } else {
        Some(('\n', to))
    }
}

/// The end of the next word after `pos` (`forward`) or the start of the
/// one before it, over the spaces, punctuation and line breaks between: a
/// run of letters, digits and `_`, or one ideograph or kana.
fn word_step(texts: &impl SelectionTexts, pos: TextPosition, forward: bool) -> TextPosition {
    let is_letter = |c: char| CharKind::of(c) == CharKind::Word;
    // `c`, passed from `at` to `next`, is part of a word.
    let is_word = |at: Walk, c: char, next: Walk| {
        is_letter(c)
            || is_apostrophe(c)
                && at
                    .beside(texts, !forward)
                    .is_some_and(|(c, _)| is_letter(c))
                && next
                    .beside(texts, forward)
                    .is_some_and(|(c, _)| is_letter(c))
    };
    // The walk carries its byte index along, so each step costs the
    // character it passes, not a scan of the text from its start.
    let mut at = Walk::new(texts, pos);
    while let Some((c, next)) = at.beside(texts, forward) {
        if is_word(at, c, next) || is_spaceless_script(c) {
            break;
        }
        at = next;
    }
    if let Some((c, next)) = at.beside(texts, forward)
        && is_spaceless_script(c)
    {
        return next.pos;
    }
    while let Some((c, next)) = at.beside(texts, forward) {
        if !is_word(at, c, next) {
            break;
        }
        at = next;
    }
    at.pos
}

/// A position with its text's UTF-8 index, for walking character by
/// character: [`char_beside`] without finding the index again each step.
#[derive(Clone, Copy)]
struct Walk {
    pos: TextPosition,
    byte: usize,
}

impl Walk {
    fn new(texts: &impl SelectionTexts, pos: TextPosition) -> Self {
        let byte = byte_offset(texts.content(pos.text), pos.offset);
        Walk { pos, byte }
    }

    /// As [`char_beside`].
    fn beside(self, texts: &impl SelectionTexts, forward: bool) -> Option<(char, Walk)> {
        let content = texts.content(self.pos.text);
        let c = if forward {
            content[self.byte..].chars().next()
        } else {
            content[..self.byte].chars().next_back()
        };
        if let Some(c) = c {
            let width = c.len_utf16() as u32;
            let (offset, byte) = if forward {
                (self.pos.offset + width, self.byte + c.len_utf8())
            } else {
                (self.pos.offset - width, self.byte - c.len_utf8())
            };
            let pos = TextPosition::new(self.pos.text, offset);
            return Some((c, Walk { pos, byte }));
        }
        let to = if forward {
            (self.pos.text + 1 < texts.len()).then(|| Walk {
                pos: TextPosition::new(self.pos.text + 1, 0),
                byte: 0,
            })?
        } else {
            let i = self.pos.text.checked_sub(1)?;
            let content = texts.content(i);
            Walk {
                pos: TextPosition::new(i, utf16_len(content)),
                byte: content.len(),
            }
        };
        let joined = continues(texts, if forward { to.pos.text } else { self.pos.text });
        if joined {
            to.beside(texts, forward)
        } else {
            Some(('\n', to))
        }
    }
}

/// The caret at `pos` (a box of no width, line high, in the texts'
/// coordinates): at the right edge of the character before it when
/// `upstream` (the end of a line), else at the left edge of the one after
/// it; at the left of the text's frame, as high as it, where the texts
/// cannot place characters ([`SelectionTexts::range_bounds`]).
fn caret(texts: &impl SelectionTexts, pos: TextPosition, upstream: bool) -> Bounds<Points> {
    let content = texts.content(pos.text);
    let stops = caret_stops(content);
    let at = byte_offset(content, pos.offset);
    // A line break's box is not on the line of the caret beside it.
    let breaks =
        |c: Option<char>| c.is_some_and(|c| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'));
    let before = stops
        .iter()
        .copied()
        .rev()
        .find(|&s| s < pos.offset)
        .filter(|_| !breaks(content[..at].chars().next_back()))
        .and_then(|s| texts.range_bounds(pos.text, s..pos.offset))
        .map(|b| (b.right(), b));
    let after = stops
        .iter()
        .copied()
        .find(|&s| s > pos.offset)
        .filter(|_| !breaks(content[at..].chars().next()))
        .and_then(|s| texts.range_bounds(pos.text, pos.offset..s))
        .map(|b| (b.left(), b));
    let edge = if upstream {
        before.or(after)
    } else {
        after.or(before)
    };
    match edge {
        Some((x, b)) => Bounds::new(point(x, b.top()), size(Points(0.0), b.size.height)),
        None => {
            let frame = texts.frame(pos.text);
            Bounds::new(frame.origin, size(Points(0.0), frame.size.height))
        }
    }
}

/// The position on the line below `caret` (`forward`) or above it nearest
/// `x`: in the focus's text while it has a line there, else in the first
/// text after it whose top is below the caret's line (the last before it
/// whose bottom is above), skipping the texts beside it on its row. Past
/// the last line, the end of the texts; before the first, their start.
fn line_step(
    texts: &impl SelectionTexts,
    pos: TextPosition,
    caret: Bounds<Points>,
    x: f32,
    forward: bool,
) -> TextPosition {
    let half = caret.size.height.0 / 2.0;
    let frame = texts.frame(pos.text);
    let in_text = |i: usize, y: f32| {
        let frame = texts.frame(i);
        let x = x.clamp(frame.left().0, frame.right().0.max(frame.left().0));
        let y = y.clamp(frame.top().0, frame.bottom().0.max(frame.top().0));
        TextPosition::new(i, texts.offset_at(i, point(Points(x), Points(y))))
    };
    // A little slack: lines and texts placed at fractional points.
    const SLACK: f32 = 0.5;
    if forward {
        let y = caret.bottom().0 + half;
        if y < frame.bottom().0 {
            return in_text(pos.text, y);
        }
        let below = (pos.text + 1..texts.len())
            .find(|&i| texts.frame(i).top().0 >= caret.bottom().0 - SLACK);
        match below {
            Some(i) => {
                let top = texts.frame(i).top().0;
                in_text(i, top + half.min(texts.frame(i).size.height.0 / 2.0))
            }
            None => document_edge(texts, true),
        }
    } else {
        let y = caret.top().0 - half;
        if y > frame.top().0 {
            return in_text(pos.text, y);
        }
        let above = (0..pos.text)
            .rev()
            .find(|&i| texts.frame(i).bottom().0 <= caret.top().0 + SLACK);
        match above {
            Some(i) => {
                let bottom = texts.frame(i).bottom().0;
                in_text(i, bottom - half.min(texts.frame(i).size.height.0 / 2.0))
            }
            None => document_edge(texts, false),
        }
    }
}

/// The end (`forward`) or the start of the line `caret` is on, in the
/// focus's text.
fn line_edge(
    texts: &impl SelectionTexts,
    pos: TextPosition,
    caret: Bounds<Points>,
    forward: bool,
) -> TextPosition {
    let frame = texts.frame(pos.text);
    let x = if forward { frame.right() } else { frame.left() };
    let y = caret.top() + caret.size.height * 0.5;
    TextPosition::new(pos.text, texts.offset_at(pos.text, point(x, y)))
}

/// The end (`forward`) or the start of the paragraph `pos` is in (its text
/// and the texts that continue it), or of the next or previous paragraph
/// when it is there already.
fn paragraph_step(texts: &impl SelectionTexts, pos: TextPosition, forward: bool) -> TextPosition {
    let (first, last) = line_of(texts, pos.text);
    if forward {
        let end = TextPosition::new(last, utf16_len(texts.content(last)));
        if pos < end || last + 1 >= texts.len() {
            return end;
        }
        let (_, next) = line_of(texts, last + 1);
        TextPosition::new(next, utf16_len(texts.content(next)))
    } else {
        let start = TextPosition::new(first, 0);
        if pos > start || first == 0 {
            return start;
        }
        let (previous, _) = line_of(texts, first - 1);
        TextPosition::new(previous, 0)
    }
}

/// The end (`forward`) or the start of all the texts.
fn document_edge(texts: &impl SelectionTexts, forward: bool) -> TextPosition {
    if forward && !texts.is_empty() {
        let last = texts.len() - 1;
        TextPosition::new(last, utf16_len(texts.content(last)))
    } else {
        TextPosition::new(0, 0)
    }
}

/// What kind of character `c` is, for word boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharKind {
    /// Letters, digits, `_`, combining marks: runs of them are words.
    Word,
    /// Spaces and tabs: a run is one unit.
    Space,
    /// A line break, punctuation, an emoji, a CJK ideograph or kana: each
    /// is a unit of its own (CJK: unless the platform's segmenter finds a
    /// word, `crate::words`).
    Single,
}

impl CharKind {
    fn of(c: char) -> Self {
        if c == '\n' || c == '\r' || c == '\u{2028}' || c == '\u{2029}' {
            CharKind::Single
        } else if c.is_whitespace() {
            CharKind::Space
        } else if is_spaceless_script(c) {
            CharKind::Single
        } else if c.is_alphanumeric() || c == '_' || is_combining_mark(c) {
            CharKind::Word
        } else {
            CharKind::Single
        }
    }
}

/// An apostrophe, typed or typographic: part of the word between two of its
/// characters (`don't`, `l’eau`), a quotation mark elsewhere.
fn is_apostrophe(c: char) -> bool {
    matches!(c, '\'' | '\u{2019}')
}

/// The kind of character `i` of `chars`: [`CharKind::of`] it, but an
/// apostrophe inside a word is of the word.
fn kind_at(chars: &[(u32, char)], i: usize) -> CharKind {
    let letter = |c: Option<&(u32, char)>| c.is_some_and(|c| CharKind::of(c.1) == CharKind::Word);
    if is_apostrophe(chars[i].1) && i > 0 && letter(chars.get(i - 1)) && letter(chars.get(i + 1)) {
        CharKind::Word
    } else {
        CharKind::of(chars[i].1)
    }
}

/// Characters of scripts written without spaces between words (CJK
/// ideographs, kana): each one is a word, unless the platform's segmenter
/// finds a longer one (`crate::words`).
fn is_spaceless_script(c: char) -> bool {
    crate::words::is_spaceless(c)
}

/// Combining marks that belong to the word before them (accents written
/// apart, as Vietnamese is).
fn is_combining_mark(c: char) -> bool {
    matches!(c,
        '\u{0300}'..='\u{036F}'
        | '\u{1AB0}'..='\u{1AFF}'
        | '\u{1DC0}'..='\u{1DFF}'
        | '\u{20D0}'..='\u{20FF}'
        | '\u{FE20}'..='\u{FE2F}'
        | '\u{200D}' // zero-width joiner
        | '\u{FE0F}' // emoji presentation
    )
}

/// The UTF-16 range of the word at UTF-16 offset `offset` of `text`: the
/// word of the character after the offset, or of the one before at a line's
/// or the text's end; with `tokens`, the token (`token_at`) there, if any.
/// Empty on an empty line or text.
fn word_range(text: &str, offset: u32, tokens: bool) -> Range<u32> {
    // UTF-16 starts of each character, with the characters.
    let chars: Vec<(u32, char)> = text
        .chars()
        .scan(0u32, |at, c| {
            let start = *at;
            *at += c.len_utf16() as u32;
            Some((start, c))
        })
        .collect();
    let len = utf16_len(text);
    let offset = snap(text, offset.min(len));
    let after = chars.partition_point(|&(start, _)| start < offset);
    let is_break = |i: usize| matches!(chars.get(i), Some((_, '\n' | '\r')) | None);
    let index = if is_break(after) {
        // At a line's or the text's end: the character before, unless the
        // line is empty.
        match after.checked_sub(1) {
            Some(before) if !is_break(before) => before,
            _ => return offset..offset,
        }
    } else {
        after
    };
    if let Some((first, last)) = tokens.then(|| token_at(&chars, index)).flatten() {
        let end = chars[last].0 + chars[last].1.len_utf16() as u32;
        return chars[first].0..end;
    }
    // Chinese or Japanese: the platform's dictionary word there, if any.
    if is_spaceless_script(chars[index].1) {
        let at = text.char_indices().nth(index).map_or(0, |(i, _)| i);
        if let Some(word) = crate::words::spaceless_word_at(text, at) {
            let start = utf16_len(&text[..word.start]);
            return start..start + utf16_len(&text[word]);
        }
    }
    let kind = kind_at(&chars, index);
    let (mut first, mut last) = (index, index);
    if kind != CharKind::Single {
        while first > 0 && kind_at(&chars, first - 1) == kind {
            first -= 1;
        }
        while last + 1 < chars.len() && kind_at(&chars, last + 1) == kind {
            last += 1;
        }
    }
    let (start, end) = (
        chars[first].0,
        chars[last].0 + chars[last].1.len_utf16() as u32,
    );
    // A word never ends inside a cluster: an emoji with a skin tone, a flag
    // or a joined family is one emoji, not its parts.
    let stops = caret_stops(text);
    let before = stops.partition_point(|&s| s <= start) - 1;
    let after = stops.partition_point(|&s| s < end);
    stops[before]..stops.get(after).copied().unwrap_or(end)
}

/// Punctuation that joins the words on both sides of it into one: a
/// hostname's dots and hyphens, a path's slashes, a URL's `://` and `%`, an
/// address's `@`, a version's dots, a port's or a time's `:`; with `query`,
/// also a URL query's `?`, `=`, `&` and fragment's `#`.
fn is_joiner(c: char, query: bool) -> bool {
    matches!(c, '-' | '.' | '/' | ':' | '@' | '~' | '%') || (query && is_query(c))
}

/// A URL query's and fragment's punctuation.
fn is_query(c: char) -> bool {
    matches!(c, '?' | '=' | '&' | '#')
}

/// Joiners a token may start with: a path's root or home (`/etc`, `~/a`),
/// a relative path's or a dotfile's dot (`./x`, `.env`), a flag's dashes
/// (`--force`), a handle's `@`.
fn is_leading(c: char) -> bool {
    matches!(c, '/' | '~' | '.' | '-' | '@')
}

/// The token around character `index` of `chars`, as indexes of its first
/// and last characters: words joined by runs of joiners (`is_joiner`) each
/// between two words, after a run of leading joiners (`is_leading`) and
/// before a directory's last `/`. A query's punctuation joins only after a
/// `/` (a URL's path): `a=b` or `really?yes` are words apart. `None` when the
/// character is a joiner in no token, or is no word's nor a joiner's.
fn token_at(chars: &[(u32, char)], index: usize) -> Option<(usize, usize)> {
    let (first, last) = grow_token(chars, index, true)?;
    match (first..=last).find(|&i| is_query(chars[i].1)) {
        Some(q) if !(first..q).any(|i| chars[i].1 == '/') => grow_token(chars, index, false),
        _ => Some((first, last)),
    }
}

/// `token_at`'s token, with the query's punctuation joining (`query`) or not.
fn grow_token(chars: &[(u32, char)], index: usize, query: bool) -> Option<(usize, usize)> {
    let word = |i: usize| kind_at(chars, i) == CharKind::Word;
    let joiner = |i: usize| is_joiner(chars[i].1, query);
    let n = chars.len();
    // A word of the token to grow from.
    let core = if word(index) {
        index
    } else if joiner(index) {
        let (mut a, mut b) = (index, index);
        while a > 0 && joiner(a - 1) {
            a -= 1;
        }
        while b + 1 < n && joiner(b + 1) {
            b += 1;
        }
        let before = a > 0 && word(a - 1);
        let after = b + 1 < n && word(b + 1);
        if before && after {
            a - 1
        } else if after && !before && (a..=b).all(|i| is_leading(chars[i].1)) {
            b + 1
        } else {
            return None;
        }
    } else {
        return None;
    };
    let (mut first, mut last) = (core, core);
    loop {
        while last + 1 < n && word(last + 1) {
            last += 1;
        }
        let mut j = last + 1;
        while j < n && joiner(j) {
            j += 1;
        }
        if j > last + 1 && j < n && word(j) {
            last = j;
        } else {
            break;
        }
    }
    loop {
        while first > 0 && word(first - 1) {
            first -= 1;
        }
        let mut j = first;
        while j > 0 && joiner(j - 1) {
            j -= 1;
        }
        if j < first && j > 0 && word(j - 1) {
            first = j - 1;
        } else {
            break;
        }
    }
    while first > 0 && is_leading(chars[first - 1].1) {
        first -= 1;
    }
    if last + 1 < n && chars[last + 1].1 == '/' {
        last += 1;
    }
    Some((first, last))
}

/// `text`'s length in UTF-16 code units.
fn utf16_len(text: &str) -> u32 {
    if text.is_ascii() {
        return text.len() as u32;
    }
    text.chars().map(|c| c.len_utf16() as u32).sum()
}

/// The UTF-8 index of UTF-16 offset `offset` of `text` (rounded down to a
/// character, clamped to the end).
fn byte_offset(text: &str, offset: u32) -> usize {
    let mut at = 0u32;
    for (byte, c) in text.char_indices() {
        let next = at + c.len_utf16() as u32;
        if next > offset {
            return byte;
        }
        at = next;
    }
    text.len()
}

/// `offset` clamped to `text` and moved out of a surrogate pair (to the
/// pair's start).
fn snap(text: &str, offset: u32) -> u32 {
    let mut at = 0u32;
    for c in text.chars() {
        let next = at + c.len_utf16() as u32;
        if next > offset {
            return at;
        }
        at = next;
    }
    at
}

/// `pos` with its offset clamped into its text and out of a surrogate pair.
fn clamp_position(texts: &impl SelectionTexts, pos: TextPosition) -> TextPosition {
    TextPosition::new(pos.text, snap(texts.content(pos.text), pos.offset))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{bounds, point, px, size};

    #[test]
    fn a_translucent_selection_color_is_the_highlight_as_written() {
        let tint = crate::geometry::percentage(0.3);
        // `selection:bg-primary/20`: the app chose the highlight's alpha.
        assert_eq!(
            highlight_color(Color(0x2563_eb33), tint),
            Color(0x2563_eb33)
        );
        assert_eq!(
            highlight_color(Color(0x2563_ebfe), tint),
            Color(0x2563_ebfe)
        );
        // `selection:bg-transparent` hides the highlight, as in CSS.
        assert_eq!(
            highlight_color(Color(0x2563_eb00), tint),
            Color(0x2563_eb00)
        );
        // An opaque color (an accent, the platform's default) is a tint.
        assert_eq!(
            highlight_color(Color(0x2563_ebff), tint),
            Color(0x2563_eb4d)
        );
        assert_eq!(
            highlight_color(Color(0x2563_ebff), crate::geometry::percentage(0.2)),
            Color(0x2563_eb33)
        );
    }

    /// The handles are as solid as the system's, whatever alpha the
    /// highlight has, but stay hidden with a transparent one.
    #[test]
    fn a_selections_handles_are_its_color_made_opaque() {
        assert_eq!(handle_color(Color(0x2563_eb33)), Color(0x2563_ebff));
        assert_eq!(handle_color(Color(0x2563_eb01)), Color(0x2563_ebff));
        assert_eq!(handle_color(Color(0x2563_ebff)), Color(0x2563_ebff));
        // `selection:bg-transparent` (a code field drawing its own) hides them.
        assert_eq!(handle_color(Color(0x2563_eb00)), Color(0x2563_eb00));
    }

    /// An apostrophe between two letters is in the word, for a double click,
    /// a long press and a step by words; one at a word's edge quotes it.
    #[test]
    fn an_apostrophe_inside_a_word_is_part_of_it() {
        for text in ["I don't know", "I don\u{2019}t know"] {
            for tokens in [false, true] {
                for at in 2..7 {
                    assert_eq!(word_range(text, at, tokens), 2..7, "{text} at {at}");
                }
            }
            let texts = Fake(vec![(
                text.to_owned(),
                bounds(point(px(0.0), px(0.0)), size(px(100.0), px(20.0))),
            )]);
            let step = |at, forward| word_step(&texts, TextPosition::new(0, at), forward).offset;
            for at in 1..7 {
                assert_eq!(step(at, true), 7, "{text} from {at}");
            }
            for at in 3..8 {
                assert_eq!(step(at, false), 2, "{text} back from {at}");
            }
        }
        for tokens in [false, true] {
            assert_eq!(word_range("'quoted' word", 1, tokens), 1..7);
            assert_eq!(word_range("'quoted' word", 0, tokens), 0..1);
            assert_eq!(word_range("'quoted' word", 7, tokens), 7..8);
            assert_eq!(word_range("the dogs' bowl", 5, tokens), 4..8);
            assert_eq!(word_range("''", 1, tokens), 1..2);
        }
        assert_eq!(word_range("rock'n'roll", 5, false), 0..11);
        assert_eq!(word_range("mother-in-law's", 0, true), 0..15);
    }

    /// [`word_step`] as it was, finding each character from its text's
    /// start: the reference the walk must agree with.
    fn word_step_by_scan(
        texts: &impl SelectionTexts,
        pos: TextPosition,
        forward: bool,
    ) -> TextPosition {
        let is_word = |c: char| CharKind::of(c) == CharKind::Word;
        let mut at = pos;
        while let Some((c, next)) = char_beside(texts, at, forward) {
            if is_word(c) || is_spaceless_script(c) {
                break;
            }
            at = next;
        }
        if let Some((c, next)) = char_beside(texts, at, forward)
            && is_spaceless_script(c)
        {
            return next;
        }
        while let Some((c, next)) = char_beside(texts, at, forward) {
            if !is_word(c) {
                break;
            }
            at = next;
        }
        at
    }

    /// Mixed scripts, surrogate pairs, punctuation and line breaks over
    /// texts that join and texts that do not.
    fn word_texts() -> Fake {
        let parts = [
            "hello",
            " ",
            "wörld",
            ", ",
            "日本語",
            "😀😀",
            "foo_bar",
            "\n",
            "  ",
            "a1",
            "—",
            "かな",
            "x",
            "\u{fffc}",
            "end.",
        ];
        let mut seed = 7u32;
        let mut texts = Vec::new();
        for _ in 0..6 {
            let mut text = String::new();
            for _ in 0..40 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                text.push_str(parts[(seed >> 16) as usize % parts.len()]);
            }
            texts.push(text);
        }
        texts.push(String::new());
        Fake(
            texts
                .into_iter()
                .map(|t| {
                    (
                        t,
                        bounds(point(px(0.0), px(0.0)), size(px(100.0), px(20.0))),
                    )
                })
                .collect(),
        )
    }

    /// Word movement walks with its byte index; it lands where finding
    /// each character from the text's start did, from every caret stop.
    #[test]
    fn word_steps_agree_with_scanning_each_character() {
        let texts = word_texts();
        for i in 0..texts.len() {
            let content = texts.content(i);
            let stops: Vec<u32> = std::iter::once(0)
                .chain(content.chars().scan(0u32, |at, c| {
                    *at += c.len_utf16() as u32;
                    Some(*at)
                }))
                .collect();
            for &offset in &stops {
                let pos = TextPosition::new(i, offset);
                for forward in [true, false] {
                    assert_eq!(
                        word_step(&texts, pos, forward),
                        word_step_by_scan(&texts, pos, forward),
                        "text {i} offset {offset} forward {forward}"
                    );
                }
            }
        }
    }

    /// Times a word step across a 10k-character text, the walk against
    /// the scan: `cargo test -p nsh-core --release word_step_timing --
    /// --ignored --nocapture`.
    #[test]
    #[ignore]
    fn word_step_timing() {
        let frame = bounds(point(px(0.0), px(0.0)), size(px(100.0), px(20.0)));
        for (name, word, gap) in [
            ("ascii", "word", " "),
            ("ascii punct", "w", " -- ,, .. ;; !! "),
            ("cjk+latin", "naïve", "。 "),
        ] {
            let mut text = String::new();
            while text.chars().count() < 10_000 {
                text.push_str(word);
                text.push_str(gap);
            }
            let texts = Fake(vec![(text.clone(), frame)]);
            let len = utf16_len(&text);
            let run = |f: &dyn Fn(TextPosition) -> TextPosition| {
                let start = std::time::Instant::now();
                let mut steps = 0u32;
                let mut pos = TextPosition::new(0, 0);
                while pos.offset < len {
                    pos = f(pos);
                    steps += 1;
                }
                (start.elapsed(), steps)
            };
            let (walk, steps) = run(&|p| word_step(&texts, p, true));
            let (scan, scan_steps) = run(&|p| word_step_by_scan(&texts, p, true));
            assert_eq!(steps, scan_steps);
            println!(
                "{name}: {steps} word steps over {len} units; per step walk {:?}, scan {:?}",
                walk / steps,
                scan / steps
            );
        }
    }

    /// Texts set in a monospace font: each character is 8pt wide, lines
    /// break at '\n' and are 20pt high.
    struct Fake(Vec<(String, Bounds<Points>)>);

    /// A frame's x, y, width and height.
    type Frame = (f32, f32, f32, f32);

    impl Fake {
        fn new(texts: &[(&str, Frame)]) -> Self {
            Fake(
                texts
                    .iter()
                    .map(|&(text, (x, y, w, h))| {
                        (
                            text.to_string(),
                            bounds(point(px(x), px(y)), size(px(w), px(h))),
                        )
                    })
                    .collect(),
            )
        }
    }

    impl SelectionTexts for Fake {
        fn len(&self) -> usize {
            self.0.len()
        }

        fn content(&self, i: usize) -> &str {
            &self.0[i].0
        }

        fn frame(&self, i: usize) -> Bounds<Points> {
            self.0[i].1
        }

        fn offset_at(&self, i: usize, point: Point<Points>) -> u32 {
            let (text, frame) = &self.0[i];
            let lines: Vec<&str> = text.split('\n').collect();
            let line =
                (((point.y - frame.top()).0 / 20.0).floor().max(0.0) as usize).min(lines.len() - 1);
            let column = ((point.x - frame.left()).0 / 8.0).round().max(0.0) as usize;
            let before: u32 = lines[..line].iter().map(|l| utf16_len(l) + 1).sum();
            let within: u32 = lines[line]
                .chars()
                .take(column)
                .map(|c| c.len_utf16() as u32)
                .sum();
            before + within
        }

        // ASCII only: a character is a UTF-16 unit.
        fn range_bounds(&self, i: usize, range: Range<u32>) -> Option<Bounds<Points>> {
            let (text, frame) = &self.0[i];
            let place = |offset: u32| {
                let before = &text[..offset as usize];
                let line = before.matches('\n').count();
                let column = before.len() - before.rfind('\n').map_or(0, |n| n + 1);
                (line as f32, column as f32)
            };
            let ((l0, c0), (l1, c1)) = (place(range.start), place(range.end));
            let (left, width) = if l0 == l1 {
                (c0 * 8.0, (c1 - c0) * 8.0)
            } else {
                (0.0, frame.size.width.0)
            };
            Some(bounds(
                point(frame.left() + px(left), frame.top() + px(l0 * 20.0)),
                size(px(width), px((l1 - l0 + 1.0) * 20.0)),
            ))
        }
    }

    #[test]
    fn explicit_ranges_snap_utf16_and_clear_missing_texts() {
        let texts = Fake::new(&[("前😀日本", (0.0, 0.0, 100.0, 20.0))]);
        let mut model = SelectionModel::new();
        assert!(model.select_range(&texts, TextPosition::new(0, 2), TextPosition::new(0, 99)));
        assert!(!model.select_range(&texts, TextPosition::new(0, 1), TextPosition::new(0, 5)));
        assert_eq!(model.text(&texts), "😀日本");
        assert_eq!(model.start_offset(&texts), 1);
        model.select_range(&texts, TextPosition::new(0, 3), TextPosition::new(0, 1));
        assert_eq!(model.text(&texts), "😀");
        assert!(model.select_range(&texts, TextPosition::new(1, 0), TextPosition::new(0, 1)));
        assert!(model.is_empty());
    }

    /// Three texts in a column: one line, two lines, one line, with gaps.
    fn column() -> Fake {
        Fake::new(&[
            ("Hello world", (0.0, 0.0, 200.0, 20.0)),
            ("Second line\nmore text", (0.0, 40.0, 200.0, 40.0)),
            ("Last", (0.0, 100.0, 200.0, 20.0)),
        ])
    }

    fn at(x: f32, y: f32) -> Point<Points> {
        point(px(x), px(y))
    }

    fn pos(text: usize, offset: u32) -> TextPosition {
        TextPosition::new(text, offset)
    }

    #[test]
    fn one_click_puts_the_anchor() {
        let texts = column();
        let mut model = SelectionModel::new();
        assert!(model.is_empty());
        assert!(model.press(&texts, at(17.0, 5.0), 1, false));
        assert!(model.is_empty());
        assert_eq!(model.bounds(), Some((pos(0, 2), pos(0, 2))));
        assert!(model.ranges(&texts).is_empty());
        assert_eq!(model.text(&texts), "");
    }

    #[test]
    fn drags_forward_and_backward_across_texts() {
        let texts = column();
        let mut model = SelectionModel::new();
        model.press(&texts, at(16.0, 5.0), 1, false);
        assert!(model.drag(&texts, at(24.0, 105.0)));
        assert_eq!(model.bounds(), Some((pos(0, 2), pos(2, 3))));
        assert_eq!(
            model.ranges(&texts),
            vec![(0, 2..11), (1, 0..21), (2, 0..3)]
        );
        assert_eq!(
            model.text(&texts),
            "llo world\n\nSecond line\nmore text\n\nLas"
        );
        assert!(
            !model.drag(&texts, at(24.0, 105.0)),
            "the same point changes nothing"
        );

        let mut model = SelectionModel::new();
        model.press(&texts, at(24.0, 105.0), 1, false);
        model.drag(&texts, at(16.0, 5.0));
        assert_eq!(model.bounds(), Some((pos(0, 2), pos(2, 3))));
        assert_eq!(
            model.ranges(&texts),
            vec![(0, 2..11), (1, 0..21), (2, 0..3)]
        );
    }

    /// The selected part of each text, united: on one line, then across
    /// the texts of the column; nothing for nothing selected.
    #[test]
    fn the_selected_bounds_unite_each_texts_part() {
        let texts = column();
        let mut model = SelectionModel::new();
        assert_eq!(model.selected_bounds(&texts), None);
        model.press(&texts, at(16.0, 5.0), 1, false);
        assert_eq!(model.selected_bounds(&texts), None);
        model.drag(&texts, at(40.0, 5.0));
        assert_eq!(
            model.selected_bounds(&texts),
            Some(bounds(point(px(16.0), px(0.0)), size(px(24.0), px(20.0))))
        );
        model.drag(&texts, at(24.0, 105.0));
        assert_eq!(
            model.selected_bounds(&texts),
            Some(bounds(point(px(0.0), px(0.0)), size(px(200.0), px(120.0))))
        );
    }

    #[test]
    fn drag_without_a_press_does_nothing() {
        let texts = column();
        let mut model = SelectionModel::new();
        assert!(!model.drag(&texts, at(10.0, 10.0)));
        assert_eq!(model.bounds(), None);
    }

    #[test]
    fn between_rows_goes_to_the_nearer_edge() {
        let texts = column();
        let mut model = SelectionModel::new();
        model.press(&texts, at(0.0, 5.0), 1, false);
        model.drag(&texts, at(50.0, 25.0));
        assert_eq!(model.bounds(), Some((pos(0, 0), pos(0, 11))));
        model.drag(&texts, at(50.0, 35.0));
        assert_eq!(model.bounds(), Some((pos(0, 0), pos(1, 0))));
        // A tie goes to the text above.
        model.drag(&texts, at(50.0, 30.0));
        assert_eq!(model.bounds(), Some((pos(0, 0), pos(0, 11))));
    }

    #[test]
    fn above_and_below_all_texts() {
        let texts = column();
        let mut model = SelectionModel::new();
        model.press(&texts, at(40.0, 105.0), 1, false);
        model.drag(&texts, at(50.0, -10.0));
        assert_eq!(model.bounds(), Some((pos(0, 0), pos(2, 4))));

        model.press(&texts, at(0.0, 5.0), 1, false);
        model.drag(&texts, at(10.0, 500.0));
        assert_eq!(model.bounds(), Some((pos(0, 0), pos(2, 4))));
        assert_eq!(
            model.text(&texts),
            "Hello world\n\nSecond line\nmore text\n\nLast"
        );
    }

    #[test]
    fn beside_a_text_on_its_row() {
        let texts = Fake::new(&[
            ("left", (0.0, 0.0, 32.0, 20.0)),
            ("right", (100.0, 0.0, 40.0, 20.0)),
        ]);
        let mut model = SelectionModel::new();
        model.press(&texts, at(8.0, 5.0), 1, false);
        // Nearer the left text: its end.
        model.drag(&texts, at(50.0, 5.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(0, 4))));
        // Nearer the right text: its start.
        model.drag(&texts, at(90.0, 5.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(1, 0))));
        // Past the right text: its end.
        model.drag(&texts, at(300.0, 5.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(1, 5))));
        assert_eq!(model.text(&texts), "eft\tright");
    }

    #[test]
    fn double_click_selects_and_drags_by_words() {
        let texts = column();
        let mut model = SelectionModel::new();
        assert!(model.press(&texts, at(56.0, 5.0), 2, false));
        assert_eq!(model.bounds(), Some((pos(0, 6), pos(0, 11))));
        assert_eq!(model.text(&texts), "world");

        // Forward into the next text: to the end of the word there.
        model.drag(&texts, at(9.0, 45.0));
        assert_eq!(model.bounds(), Some((pos(0, 6), pos(1, 6))));
        // Back before the anchor's word: from the start of the word there to
        // the end of the anchor's.
        model.drag(&texts, at(8.0, 5.0));
        assert_eq!(model.bounds(), Some((pos(0, 0), pos(0, 11))));
        assert_eq!(model.text(&texts), "Hello world");
        // Back inside the anchor's word: just it.
        model.drag(&texts, at(64.0, 5.0));
        assert_eq!(model.bounds(), Some((pos(0, 6), pos(0, 11))));
    }

    #[test]
    fn double_click_at_a_line_end_selects_the_word_before() {
        let texts = column();
        let mut model = SelectionModel::new();
        model.press(&texts, at(150.0, 45.0), 2, false);
        assert_eq!(model.text(&texts), "line");
        model.press(&texts, at(150.0, 5.0), 2, false);
        assert_eq!(model.text(&texts), "world");
    }

    #[test]
    fn triple_click_selects_and_drags_by_paragraphs() {
        let texts = column();
        let mut model = SelectionModel::new();
        model.press(&texts, at(20.0, 65.0), 3, false);
        assert_eq!(model.bounds(), Some((pos(1, 0), pos(1, 21))));
        model.drag(&texts, at(8.0, 105.0));
        assert_eq!(model.bounds(), Some((pos(1, 0), pos(2, 4))));
        assert_eq!(model.text(&texts), "Second line\nmore text\n\nLast");
        model.drag(&texts, at(8.0, 5.0));
        assert_eq!(model.bounds(), Some((pos(0, 0), pos(1, 21))));
    }

    #[test]
    fn shift_click_extends_from_the_anchor() {
        let texts = column();
        let mut model = SelectionModel::new();
        model.press(&texts, at(16.0, 5.0), 1, false);
        assert!(model.press(&texts, at(24.0, 105.0), 1, true));
        assert_eq!(model.bounds(), Some((pos(0, 2), pos(2, 3))));
        // Again, before the anchor.
        model.press(&texts, at(8.0, 5.0), 1, true);
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(0, 2))));

        // By words after a double click.
        model.press(&texts, at(56.0, 5.0), 2, false);
        model.press(&texts, at(8.0, 105.0), 1, true);
        assert_eq!(model.bounds(), Some((pos(0, 6), pos(2, 4))));

        // Without a selection, a Shift-click is a click.
        let mut model = SelectionModel::new();
        model.press(&texts, at(16.0, 5.0), 1, true);
        assert_eq!(model.bounds(), Some((pos(0, 2), pos(0, 2))));
    }

    #[test]
    fn long_press_selects_a_word() {
        let texts = column();
        let mut model = SelectionModel::new();
        assert!(model.select_word_at(&texts, at(10.0, 65.0)));
        assert_eq!(model.text(&texts), "more");
    }

    #[test]
    fn handles_move_their_end_and_swap_when_crossing() {
        let texts = column();
        let mut model = SelectionModel::new();
        assert!(!model.move_handle(&texts, Handle::End, at(0.0, 0.0)));
        assert!(model.select_all(&texts));
        assert_eq!(model.bounds(), Some((pos(0, 0), pos(2, 4))));
        assert!(model.move_handle(&texts, Handle::End, at(16.0, 5.0)));
        assert_eq!(model.bounds(), Some((pos(0, 0), pos(0, 2))));
        assert!(model.move_handle(&texts, Handle::Start, at(8.0, 45.0)));
        assert_eq!(model.bounds(), Some((pos(0, 2), pos(1, 1))));
        assert_eq!(model.text(&texts), "llo world\n\nS");
        // The start handle passed the end: it is the end now.
        assert!(model.move_handle(&texts, Handle::End, at(24.0, 5.0)));
        assert_eq!(model.bounds(), Some((pos(0, 2), pos(0, 3))));
    }

    /// Texts with runs ([`SelectionTexts::attributed`]), one per row,
    /// the rows `.1` apart, with an optional marker each.
    struct Rich(Vec<(AttributedText, Option<&'static str>)>, f32);

    impl SelectionTexts for Rich {
        fn len(&self) -> usize {
            self.0.len()
        }

        fn content(&self, i: usize) -> &str {
            &self.0[i].0.text
        }

        fn copied(&self, i: usize, range: Range<u32>) -> String {
            self.0[i].0.copied_text(range)
        }

        fn attributed(&self, i: usize) -> Option<&AttributedText> {
            Some(&self.0[i].0)
        }

        fn marker(&self, i: usize) -> Option<&str> {
            self.0[i].1
        }

        fn frame(&self, i: usize) -> Bounds<Points> {
            bounds(
                point(px(0.0), px(i as f32 * (20.0 + self.1))),
                size(px(400.0), px(20.0)),
            )
        }

        fn offset_at(&self, _: usize, _: Point<Points>) -> u32 {
            0
        }
    }

    fn rich(parts: &[(&str, u16, bool, Option<&str>)]) -> AttributedText {
        let mut t = AttributedText::default();
        for &(s, weight, italic, href) in parts {
            let start = t.len_utf16();
            t.push(
                s,
                crate::ResolvedTextStyle {
                    font_weight: weight,
                    italic,
                    ..Default::default()
                },
            );
            if let Some(href) = href {
                t.link_hrefs
                    .push(crate::text::LinkHref::new(t.links.len() as u32, href));
                t.links.push(crate::text::TextLink {
                    start,
                    end: t.len_utf16(),
                    node: 0,
                    events: Default::default(),
                    focus_stop: true,
                });
            }
        }
        t
    }

    #[test]
    fn html_keeps_bold_italic_and_links() {
        let texts = Rich(
            vec![
                (rich(&[("Title", 700, false, None)]), None),
                (
                    rich(&[
                        ("See ", 400, false, None),
                        ("the <docs>", 400, false, Some("https://x.y/?a=1&b=\"2\"")),
                        (" and ", 400, false, None),
                        ("this", 600, true, None),
                    ]),
                    None,
                ),
                (rich(&[("one & two", 400, true, None)]), Some("\u{2022}")),
            ],
            12.0,
        );
        let mut model = SelectionModel::new();
        assert!(model.select_all(&texts));
        assert_eq!(
            model.text(&texts),
            "Title\n\nSee the <docs> and this\n\n\u{2022} one & two"
        );
        assert_eq!(
            model.html(&texts).as_deref(),
            Some(
                "<meta charset=\"utf-8\"><p><b>Title</b></p><p>See \
                 <a href=\"https://x.y/?a=1&amp;b=&quot;2&quot;\">the &lt;docs&gt;</a> and \
                 <b><i>this</i></b></p><p>\u{2022} <i>one &amp; two</i></p>"
            )
        );
    }

    #[test]
    fn html_of_plain_text_is_none() {
        let texts = Rich(
            vec![
                (rich(&[("one", 400, false, None)]), None),
                (rich(&[("two\nthree", 400, false, None)]), None),
            ],
            0.0,
        );
        let mut model = SelectionModel::new();
        assert!(model.select_all(&texts));
        assert_eq!(model.text(&texts), "one\ntwo\nthree");
        assert_eq!(model.html(&texts), None);
        // Line breaks inside a text and rows without a gap are `<br>`s.
        let texts = Rich(
            vec![
                (rich(&[("one", 700, false, None)]), None),
                (rich(&[("two\nthree", 400, false, None)]), None),
            ],
            0.0,
        );
        assert_eq!(
            model.html(&texts).as_deref(),
            Some("<meta charset=\"utf-8\"><p><b>one</b><br>two<br>three</p>")
        );
    }

    #[test]
    fn copied_html_skips_hidden_runs_and_uses_copy_texts() {
        let bold = crate::ResolvedTextStyle {
            font_weight: 700,
            ..Default::default()
        };
        let mut t = AttributedText::default();
        t.push("a", bold);
        t.push("hidden", bold.hide());
        t.copy_texts
            .push(crate::AttachmentCopyText::new(t.len_utf16(), "$x<1$"));
        t.push_attachment(crate::geometry::size_pt(8.0, 8.0), bold);
        t.push_attachment(crate::geometry::size_pt(8.0, 8.0), bold);
        let len = t.len_utf16();
        assert_eq!(
            t.copied_html(0..len),
            ("<b>a$x&lt;1$</b>".to_string(), true)
        );
        assert_eq!(t.copied_html(1..7), (String::new(), false));
    }

    #[test]
    fn select_all_and_clear() {
        let texts = column();
        let mut model = SelectionModel::new();
        assert!(model.select_all(&texts));
        assert!(!model.select_all(&texts));
        assert_eq!(
            model.ranges(&texts),
            vec![(0, 0..11), (1, 0..21), (2, 0..4)]
        );
        assert!(model.clear());
        assert!(!model.clear());
        assert_eq!(model.bounds(), None);

        let none = Fake(Vec::new());
        assert!(!model.select_all(&none));
        assert!(!model.press(&none, at(0.0, 0.0), 1, false));
    }

    #[test]
    fn copies_rows_with_tabs_and_leaves_attachments_out() {
        let texts = Fake::new(&[
            ("ab\u{FFFC}c", (0.0, 0.0, 80.0, 20.0)),
            ("de", (100.0, 5.0, 80.0, 20.0)),
            ("fg", (0.0, 40.0, 80.0, 20.0)),
            ("", (0.0, 60.0, 80.0, 20.0)),
            ("h", (0.0, 80.0, 80.0, 20.0)),
        ]);
        let mut model = SelectionModel::new();
        model.select_all(&texts);
        // The empty text is a blank line inside the selection: it keeps its
        // line in the copy, though it has nothing to highlight.
        assert_eq!(model.text(&texts), "abc\tde\nfg\n\nh");
        assert_eq!(model.ranges(&texts).len(), 4, "the empty text has no range");
    }

    #[test]
    fn never_splits_surrogate_pairs() {
        let texts = Fake::new(&[("a😀b c", (0.0, 0.0, 200.0, 20.0))]);
        let mut model = SelectionModel::new();
        model.press(&texts, at(9.0, 5.0), 2, false);
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(0, 3))));
        assert_eq!(model.text(&texts), "😀");
        model.press(&texts, at(0.0, 5.0), 1, false);
        model.drag(&texts, at(16.0, 5.0));
        assert_eq!(model.text(&texts), "a😀");

        assert_eq!(snap("a😀b", 2), 1);
        assert_eq!(snap("a😀b", 3), 3);
        assert_eq!(snap("a😀b", 9), 4);
        assert_eq!(byte_offset("a😀b", 3), 5);
        assert_eq!(word_range("a😀b", 2, false), 1..3);
    }

    #[test]
    fn words_in_latin_and_cjk() {
        let text = "中文abc 测试, café_1  x\n\nend";
        let word = |offset| {
            let range = word_range(text, offset, false);
            let (from, to) = (byte_offset(text, range.start), byte_offset(text, range.end));
            text[from..to].to_string()
        };
        assert_eq!(word(0), "中");
        assert_eq!(word(1), "文");
        assert_eq!(word(2), "abc");
        assert_eq!(word(4), "abc");
        assert_eq!(word(5), " ");
        assert_eq!(word(6), "测");
        assert_eq!(word(8), ",");
        assert_eq!(word(10), "café_1");
        assert_eq!(word(16), "  ");
        // At the end of a line: the word before; on an empty line: nothing.
        assert_eq!(word(19), "x");
        assert_eq!(word(20), "");
        assert_eq!(word(24), "end");
        assert_eq!(word_range("", 0, false), 0..0);
    }

    #[test]
    fn a_word_takes_a_whole_emoji_cluster() {
        // A skin tone, a joined family, a flag and an emoji presentation
        // are each one emoji: a double click takes all of it.
        for emoji in [
            "👍🏽",
            "👨\u{200D}👩\u{200D}👧",
            "🇺🇸",
            "❤\u{FE0F}",
            "#\u{FE0F}\u{20E3}",
        ] {
            let text = format!("a {emoji} b");
            let len = utf16_len(emoji);
            for skip in 0..len {
                assert_eq!(
                    word_range(&text, 2 + skip, false),
                    2..2 + len,
                    "{emoji:?} at {skip}"
                );
            }
            // The end of the line takes the emoji before it whole.
            let text = format!("a {emoji}");
            assert_eq!(word_range(&text, 2 + len, false), 2..2 + len, "{emoji:?}");
        }
        // Two flags side by side stay two.
        assert_eq!(word_range("🇺🇸🇬🇧", 0, false), 0..4);
        assert_eq!(word_range("🇺🇸🇬🇧", 4, false), 4..8);
    }

    /// The word `word_range` finds at each `at` of `text` (the first
    /// occurrence of `at`, then `skip` characters into it).
    fn word_at(text: &str, at: &str, skip: usize) -> String {
        let byte = text.find(at).expect("in the text") + at.char_indices().nth(skip).unwrap().0;
        let offset = utf16_len(&text[..byte]);
        let range = word_range(text, offset, true);
        text[byte_offset(text, range.start)..byte_offset(text, range.end)].to_string()
    }

    #[test]
    fn hostnames_urls_paths_and_ids_are_one_word() {
        let host = "Open demo-app.pages.dev now.";
        for (at, skip) in [
            ("demo", 0),
            ("demo", 3),
            ("-app", 0),
            ("app", 1),
            (".pages", 0),
            ("dev", 2),
        ] {
            assert_eq!(
                word_at(host, at, skip),
                "demo-app.pages.dev",
                "at {at}+{skip}"
            );
        }
        let url = "See https://x.y/a-b?c=1, then";
        for (at, skip) in [("https", 0), ("://", 1), ("x.y", 2), ("a-b", 2), ("c=1", 2)] {
            assert_eq!(
                word_at(url, at, skip),
                "https://x.y/a-b?c=1",
                "at {at}+{skip}"
            );
        }
        assert_eq!(word_at("edit ~/a/b-c.md today", "b-c", 0), "~/a/b-c.md");
        assert_eq!(word_at("edit ~/a/b-c.md today", "~", 0), "~/a/b-c.md");
        assert_eq!(word_at("(in /etc/hosts)", "hosts", 0), "/etc/hosts");
        assert_eq!(word_at("cd client/ui/ first", "ui", 0), "client/ui/");
        assert_eq!(word_at("run with --force-all", "force", 0), "--force-all");
        assert_eq!(word_at("mail me@x.io.", "me", 0), "me@x.io");
        assert_eq!(word_at("NSH v0.5.1 is out", "5", 0), "v0.5.1");
        assert_eq!(word_at("id ab-1234cdef ok", "12", 0), "ab-1234cdef");
        assert_eq!(word_at("worker `abc_def-1` here", "def", 0), "abc_def-1");
        // Punctuation after a token, or alone, stays out of it.
        assert_eq!(word_at("It ends with foo.", "foo", 1), "foo");
        assert_eq!(word_at("It ends with foo.", ".", 0), ".");
        assert_eq!(
            word_at("(see demo-app.pages.dev)", "dev", 0),
            "demo-app.pages.dev"
        );
        assert_eq!(word_at("one, two", "one", 0), "one");
        assert_eq!(word_at("a - b", "-", 0), "-");
        assert_eq!(word_at("so -- then", "--", 0), "-");
        // Prose and CJK as before.
        assert_eq!(word_at("the quick brown fox", "quick", 2), "quick");
        assert_eq!(word_at("it's here", "it", 0), "it's");
        assert_eq!(word_at("中文demo-app.pages.dev。", "中", 0), "中");
        assert_eq!(
            word_at("中文demo-app.pages.dev。", "app", 0),
            "demo-app.pages.dev"
        );
        assert_eq!(word_at("测试。日本", "。", 0), "。");
        assert_eq!(word_at("测试-日本", "-", 0), "-");
    }

    #[test]
    fn a_long_press_selects_a_hostname_whole_and_a_double_click_its_word() {
        let texts = Fake::new(&[("Open demo-app.pages.dev now.", (0.0, 0.0, 300.0, 20.0))]);
        let mut model = SelectionModel::new();
        // On `demo` (characters 5 to 8, 8pt each).
        assert!(model.select_word_at(&texts, at(44.0, 10.0)));
        assert_eq!(model.text(&texts), "demo-app.pages.dev");
        // A double click (desktops), as the platforms' own text views do.
        model.press(&texts, at(44.0, 10.0), 2, false);
        assert_eq!(model.text(&texts), "demo");
        model.drag(&texts, at(124.0, 10.0));
        assert_eq!(model.text(&texts), "demo-app.pages");
    }

    #[test]
    fn a_query_joins_only_in_a_url_and_operators_never() {
        assert_eq!(
            word_at("go to https://x.y/a?b=1&c=2#d now", "c=2", 0),
            "https://x.y/a?b=1&c=2#d"
        );
        assert_eq!(word_at("go to x.y/a?b=1 now", "b=1", 2), "x.y/a?b=1");
        assert_eq!(word_at("set a=b first", "a=b", 0), "a");
        assert_eq!(word_at("set a=b first", "a=b", 2), "b");
        assert_eq!(word_at("then x+y is", "x+y", 0), "x");
        assert_eq!(word_at("really?yes", "yes", 0), "yes");
        assert_eq!(word_at("issue#12 here", "issue", 0), "issue");
        // A time, a port, a key and a missing space after a period are
        // written as tokens are: they stay one.
        assert_eq!(word_at("at 12:30 today", "30", 0), "12:30");
        assert_eq!(
            word_at("on localhost:8080 now", "8080", 0),
            "localhost:8080"
        );
        assert_eq!(word_at("key:value pairs", "key", 0), "key:value");
        assert_eq!(word_at("the end.Next one", "end", 0), "end.Next");
    }

    #[test]
    fn a_token_a_wrap_cut_after_a_hyphen_is_one_word() {
        // `demo-` ends the first line, `app.pages.dev` starts the next.
        let texts = Wrapped(
            Fake::new(&[
                ("Open demo-", (0.0, 0.0, 80.0, 20.0)),
                ("app.pages.dev now.", (0.0, 20.0, 144.0, 20.0)),
            ]),
            vec![false, true],
        );
        let mut model = SelectionModel::new();
        model.select_word_at(&texts, at(44.0, 5.0));
        assert_eq!(model.text(&texts), "demo-app.pages.dev");
        assert_eq!(model.bounds(), Some((pos(0, 5), pos(1, 13))));
        model.select_word_at(&texts, at(4.0, 25.0));
        assert_eq!(model.text(&texts), "demo-app.pages.dev");
        // A double click selects the word alone, wrapped or not.
        model.press(&texts, at(44.0, 5.0), 2, false);
        assert_eq!(model.text(&texts), "demo");
    }

    #[test]
    fn texts_changed_clamps_and_clears() {
        let texts = column();
        let mut model = SelectionModel::new();
        model.press(&texts, at(16.0, 5.0), 1, false);
        model.drag(&texts, at(24.0, 105.0));

        let shorter = Fake::new(&[
            ("Hello world", (0.0, 0.0, 200.0, 20.0)),
            ("Second", (0.0, 40.0, 200.0, 20.0)),
            ("L", (0.0, 100.0, 200.0, 20.0)),
        ]);
        assert!(model.texts_changed(&shorter));
        assert_eq!(model.bounds(), Some((pos(0, 2), pos(2, 1))));
        assert!(!model.texts_changed(&shorter));

        let fewer = Fake::new(&[("Hello world", (0.0, 0.0, 200.0, 20.0))]);
        assert!(model.texts_changed(&fewer));
        assert_eq!(model.bounds(), None);
        assert!(!model.texts_changed(&fewer));
    }

    #[test]
    fn other_text_in_the_same_view_clears_the_selection() {
        let select = |texts: &Fake| {
            let mut model = SelectionModel::new();
            model.press(texts, at(16.0, 5.0), 1, false);
            model.drag(texts, at(48.0, 5.0));
            assert_eq!(model.text(texts), "llo ");
            model
        };
        let one = |text| Fake::new(&[(text, (0.0, 0.0, 200.0, 20.0))]);
        let mut model = select(&one("Hello world"));
        // Text streamed in after it, or changed there, leaves it be.
        assert!(!model.texts_changed(&one("Hello world, and more")));
        assert!(!model.texts_changed(&one("Hello there")));
        assert_eq!(model.bounds(), Some((pos(0, 2), pos(0, 6))));
        // Another message shown in the same view.
        assert!(model.texts_changed(&one("Good morning")));
        assert_eq!(model.bounds(), None);
    }

    /// Texts with keys of their own, as backends give them (their nodes).
    struct Keyed(Fake, Vec<u64>);

    impl SelectionTexts for Keyed {
        fn len(&self) -> usize {
            self.0.len()
        }

        fn content(&self, i: usize) -> &str {
            self.0.content(i)
        }

        fn frame(&self, i: usize) -> Bounds<Points> {
            self.0.frame(i)
        }

        fn offset_at(&self, i: usize, point: Point<Points>) -> u32 {
            self.0.offset_at(i, point)
        }

        fn key(&self, i: usize) -> u64 {
            self.1[i]
        }
    }

    #[test]
    fn the_ends_keep_the_order_the_user_made_them_in() {
        let texts = Keyed(column(), vec![10, 20, 30]);
        let mut model = SelectionModel::new();
        assert_eq!(model.ends(&texts), None);
        // A drag upward: from "Last" back into "Second line".
        model.press(&texts, at(16.0, 105.0), 1, false);
        assert_eq!(model.ends(&texts), None, "a caret has no ends");
        model.drag(&texts, at(8.0, 45.0));
        assert_eq!(model.ends(&texts), Some([(30, 2), (20, 1)]));
        assert_eq!(
            end_fields([(30, 2), (20, 1)]).map(|(k, _)| k),
            [
                "anchorNode",
                "anchorNodeOffset",
                "focusNode",
                "focusNodeOffset"
            ]
        );
    }

    #[test]
    fn a_copy_offset_counts_the_breaks_a_copy_puts_between_texts() {
        let texts = column();
        // "Hello world" and a blank line (a block gap) before "Second".
        assert_eq!(copy_offset(&texts, pos(0, 0)), 0);
        assert_eq!(copy_offset(&texts, pos(1, 0)), 13);
        assert_eq!(copy_offset(&texts, pos(1, 3)), 16);
        assert_eq!(copy_offset(&texts, pos(2, 0)), 13 + 21 + 2);
    }

    #[test]
    fn a_selection_follows_its_texts_by_key() {
        let texts = Keyed(column(), vec![10, 20, 30]);
        let mut model = SelectionModel::new();
        model.press(&texts, at(0.0, 45.0), 1, false);
        model.drag(&texts, at(16.0, 105.0));
        assert_eq!(model.bounds(), Some((pos(1, 0), pos(2, 2))));
        // A text comes before them: the selection moves with its texts.
        let more = Keyed(
            Fake::new(&[
                ("New", (0.0, 0.0, 200.0, 20.0)),
                ("Hello world", (0.0, 30.0, 200.0, 20.0)),
                ("Second line\nmore text", (0.0, 70.0, 200.0, 40.0)),
                ("Last", (0.0, 130.0, 200.0, 20.0)),
            ]),
            vec![5, 10, 20, 30],
        );
        assert!(model.texts_changed(&more));
        assert_eq!(model.bounds(), Some((pos(2, 0), pos(3, 2))));
        assert_eq!(model.text(&more), "Second line\nmore text\n\nLa");
        // The text of an end goes: the selection goes too.
        let gone = Keyed(
            Fake::new(&[
                ("New", (0.0, 0.0, 200.0, 20.0)),
                ("Second line\nmore text", (0.0, 70.0, 200.0, 40.0)),
            ]),
            vec![5, 20],
        );
        assert!(model.texts_changed(&gone));
        assert!(model.bounds().is_none());
    }

    #[test]
    fn stacked_children_go_by_their_tops_and_rows_stay_in_mount_order() {
        let frame = |x: f32, y: f32, h: f32| bounds(point(px(x), px(y)), size(px(100.0), px(h)));
        // Recycled cells: mounted showing rows 2, 0, 1 (two texts in the
        // first), and an empty spare cell overlapping them.
        let runs = [
            (frame(0.0, 200.0, 100.0), 0..2),
            (frame(0.0, 0.0, 300.0), 2..2),
            (frame(0.0, 0.0, 100.0), 2..3),
            (frame(0.0, 100.0, 100.0), 3..4),
        ];
        let order = reading_order(&runs).unwrap();
        assert_eq!(order, [2, 3, 0, 1]);
        let mut items = vec!["x", "c1", "c2", "a", "b"];
        let shifted: Vec<usize> = order.iter().map(|i| i + 1).collect();
        reorder(&mut items, 1, &shifted);
        assert_eq!(items, ["x", "a", "b", "c1", "c2"]);
        // Texts listed after the group stay behind it.
        let mut items = vec!["x", "c1", "c2", "a", "b", "y", "z"];
        reorder(&mut items, 1, &shifted);
        assert_eq!(items, ["x", "a", "b", "c1", "c2", "y", "z"]);
        // Already in order, a row, an overlay: mount order.
        let in_order = [
            (frame(0.0, 0.0, 10.0), 0..1),
            (frame(0.0, 10.0, 10.0), 1..2),
        ];
        assert_eq!(reading_order(&in_order), None);
        let row = [
            (frame(200.0, 0.0, 20.0), 0..1),
            (frame(0.0, 0.0, 20.0), 1..2),
        ];
        assert_eq!(reading_order(&row), None);
        let overlay = [
            (frame(0.0, 50.0, 100.0), 0..1),
            (frame(0.0, 0.0, 100.0), 1..2),
        ];
        assert_eq!(reading_order(&overlay), None);
    }

    #[test]
    fn kept_rows_follow_the_ends_texts() {
        let texts = column();
        let mut model = SelectionModel::new();
        let mut kept = KeptRows::default();
        assert_eq!(kept.changed(&model), None);
        model.press(&texts, at(4.0, 4.0), 1, false);
        model.drag(&texts, at(4.0, 64.0));
        assert!(!kept.changed(&model).unwrap().is_empty());
        assert_eq!(kept.changed(&model), None);
        model.clear();
        assert_eq!(kept.changed(&model), Some(Vec::new()));
    }

    #[test]
    fn autoscroll_starts_inside_the_edge_and_speeds_up_outward() {
        let step = |at: f32| autoscroll_step(Points(at), Points(400.0));
        assert_eq!(step(200.0), Points(0.0));
        assert_eq!(step(17.0), Points(0.0));
        assert!(step(15.0) < Points(0.0));
        assert!(step(385.0) > Points(0.0));
        assert_eq!(step(400.0 - 16.0 + 96.0), AUTOSCROLL_MAX);
        assert_eq!(step(-500.0), Points(-AUTOSCROLL_MAX.0));
        assert!(step(420.0) > step(390.0));
    }

    /// Texts of which some continue the one before them (a long line's
    /// wrapped parts).
    struct Wrapped(Fake, Vec<bool>);

    impl SelectionTexts for Wrapped {
        fn len(&self) -> usize {
            self.0.len()
        }

        fn content(&self, i: usize) -> &str {
            self.0.content(i)
        }

        fn frame(&self, i: usize) -> Bounds<Points> {
            self.0.frame(i)
        }

        fn offset_at(&self, i: usize, point: Point<Points>) -> u32 {
            self.0.offset_at(i, point)
        }

        fn continues(&self, i: usize) -> bool {
            self.1[i]
        }
    }

    /// A wrapped part that ends in the space it wrapped at: the platforms
    /// measure it without that space (it hangs past the box), so a drag
    /// past the box's end takes the space too, and a copy across the wrap
    /// keeps it (#6110).
    #[test]
    fn a_drag_past_a_wrapped_part_takes_the_space_it_wrapped_at() {
        // `time zone ` is 10 characters, its box 9 wide (8pt each).
        let texts = Wrapped(
            Fake::new(&[
                ("time zone ", (0.0, 0.0, 72.0, 20.0)),
                ("DEFAULT now()", (0.0, 20.0, 104.0, 20.0)),
            ]),
            vec![false, true],
        );
        let mut model = SelectionModel::new();
        model.press(&texts, at(8.0, 5.0), 1, false);
        model.drag(&texts, at(150.0, 5.0));
        assert_eq!(model.focus(), Some(pos(0, 10)));
        assert_eq!(model.ranges(&texts), vec![(0, 1..10)]);
        assert_eq!(model.text(&texts), "ime zone ");
        // On into the next part: the line as written.
        model.drag(&texts, at(56.0, 25.0));
        assert_eq!(model.text(&texts), "ime zone DEFAULT");
        // A text no part continues keeps its box's end.
        let alone = Wrapped(
            Fake::new(&[("time zone ", (0.0, 0.0, 72.0, 20.0))]),
            vec![false],
        );
        let mut model = SelectionModel::new();
        model.press(&alone, at(8.0, 5.0), 1, false);
        model.drag(&alone, at(150.0, 5.0));
        assert_eq!(model.focus(), Some(pos(0, 9)));
    }

    /// `first line` alone, then `a long li` + `ne wrapped` (one line in two
    /// parts, the second continuing the first), then `last`.
    #[test]
    fn a_copy_keeps_the_blank_lines_inside_the_selection() {
        let texts = Fake::new(&[
            ("}", (0.0, 0.0, 200.0, 20.0)),
            ("", (0.0, 20.0, 0.0, 20.0)),
            ("next", (0.0, 40.0, 200.0, 20.0)),
        ]);
        let mut model = SelectionModel::new();
        model.select_all(&texts);
        assert_eq!(model.text(&texts), "}\n\nnext");
    }

    // The keys that extend a selection.

    fn keyed(texts: &impl SelectionTexts, from: TextPosition) -> SelectionModel {
        let mut model = SelectionModel::new();
        model.select_range(texts, from, from);
        model
    }

    #[test]
    fn keys_do_nothing_before_a_press() {
        let texts = column();
        let mut model = SelectionModel::new();
        assert!(!model.extend(&texts, Movement::Character, Direction::Forward));
        assert_eq!(model.bounds(), None);
    }

    #[test]
    fn a_character_key_extends_from_a_press_and_crosses_texts() {
        let texts = column();
        let mut model = SelectionModel::new();
        model.press(&texts, at(72.0, 5.0), 1, false);
        assert_eq!(model.focus(), Some(pos(0, 9)));
        for _ in 0..2 {
            assert!(model.extend(&texts, Movement::Character, Direction::Forward));
        }
        assert_eq!(model.text(&texts), "ld");
        // The end of a text, then the next one's start: the break between.
        assert!(model.extend(&texts, Movement::Character, Direction::Forward));
        assert_eq!(model.focus(), Some(pos(1, 0)));
        assert!(model.extend(&texts, Movement::Character, Direction::Forward));
        assert_eq!(model.text(&texts), "ld\n\nS");
        // Back past the anchor: the anchor stays.
        for _ in 0..6 {
            model.extend(&texts, Movement::Character, Direction::Backward);
        }
        assert_eq!(model.bounds(), Some((pos(0, 7), pos(0, 9))));
        assert_eq!(model.text(&texts), "or");
        // At the start of the texts, nothing moves.
        let mut model = keyed(&texts, pos(0, 0));
        assert!(!model.extend(&texts, Movement::Character, Direction::Backward));
        let mut model = keyed(&texts, pos(2, 4));
        assert!(!model.extend(&texts, Movement::Character, Direction::Forward));
    }

    #[test]
    fn a_character_key_steps_over_clusters() {
        let texts = Fake::new(&[("e\u{301}🇩🇪👍🏽\r\nx", (0.0, 0.0, 200.0, 40.0))]);
        let mut model = keyed(&texts, pos(0, 0));
        let mut stops = Vec::new();
        while model.extend(&texts, Movement::Character, Direction::Forward) {
            stops.push(model.focus().unwrap().offset);
        }
        assert_eq!(stops, vec![2, 6, 10, 12, 13]);
        let mut back = Vec::new();
        while model.extend(&texts, Movement::Character, Direction::Backward) {
            back.push(model.focus().unwrap().offset);
        }
        assert_eq!(back, vec![12, 10, 6, 2, 0]);
    }

    #[test]
    fn a_character_key_runs_on_across_a_wrapped_lines_parts() {
        let texts = wrapped();
        let mut model = keyed(&texts, pos(1, 8));
        model.extend(&texts, Movement::Character, Direction::Forward);
        assert_eq!(model.focus(), Some(pos(1, 9)));
        // The part after starts where this one ends: one more character.
        model.extend(&texts, Movement::Character, Direction::Forward);
        assert_eq!(model.focus(), Some(pos(2, 1)));
        assert_eq!(model.text(&texts), "in");
        model.extend(&texts, Movement::Character, Direction::Backward);
        model.extend(&texts, Movement::Character, Direction::Backward);
        assert_eq!(model.focus(), Some(pos(1, 8)));
    }

    #[test]
    fn a_word_key_goes_over_spaces_and_punctuation_to_a_words_edge() {
        let texts = Fake::new(&[
            ("foo, bar.baz  ", (0.0, 0.0, 200.0, 20.0)),
            ("  next 日本", (0.0, 20.0, 200.0, 20.0)),
        ]);
        let mut model = keyed(&texts, pos(0, 0));
        let mut stops = Vec::new();
        while model.extend(&texts, Movement::Word, Direction::Forward) {
            stops.push(model.focus().unwrap());
        }
        assert_eq!(
            stops,
            vec![
                pos(0, 3),
                pos(0, 8),
                pos(0, 12),
                pos(1, 6),
                pos(1, 8),
                pos(1, 9)
            ]
        );
        let mut back = Vec::new();
        while model.extend(&texts, Movement::Word, Direction::Backward) {
            back.push(model.focus().unwrap());
        }
        assert_eq!(
            back,
            vec![
                pos(1, 8),
                pos(1, 7),
                pos(1, 2),
                pos(0, 9),
                pos(0, 5),
                pos(0, 0)
            ]
        );
    }

    #[test]
    fn a_line_key_keeps_its_x_across_short_lines_and_texts() {
        let texts = Fake::new(&[
            (
                "a long first line\nab\nanother long line",
                (0.0, 0.0, 200.0, 60.0),
            ),
            ("x", (0.0, 70.0, 200.0, 20.0)),
            ("the last long line", (0.0, 100.0, 200.0, 20.0)),
        ]);
        // Column 10 of the first line.
        let mut model = keyed(&texts, pos(0, 10));
        model.extend(&texts, Movement::Line, Direction::Forward);
        assert_eq!(model.focus(), Some(pos(0, 20)), "the end of `ab`");
        model.extend(&texts, Movement::Line, Direction::Forward);
        assert_eq!(model.focus(), Some(pos(0, 31)), "column 10 again");
        model.extend(&texts, Movement::Line, Direction::Forward);
        assert_eq!(model.focus(), Some(pos(1, 1)), "the end of `x`");
        model.extend(&texts, Movement::Line, Direction::Forward);
        assert_eq!(model.focus(), Some(pos(2, 10)));
        // Past the last line: the end.
        model.extend(&texts, Movement::Line, Direction::Forward);
        assert_eq!(model.focus(), Some(pos(2, 18)));
        // Another key forgets the x.
        let mut model = keyed(&texts, pos(2, 10));
        model.extend(&texts, Movement::Line, Direction::Backward);
        assert_eq!(model.focus(), Some(pos(1, 1)));
        model.extend(&texts, Movement::Character, Direction::Backward);
        model.extend(&texts, Movement::Line, Direction::Backward);
        assert_eq!(model.focus(), Some(pos(0, 21)), "column 0 of the last line");
        model.extend(&texts, Movement::Line, Direction::Backward);
        model.extend(&texts, Movement::Line, Direction::Backward);
        assert_eq!(model.focus(), Some(pos(0, 0)));
        // Before the first line: the start.
        model.extend(&texts, Movement::Line, Direction::Backward);
        assert_eq!(model.focus(), Some(pos(0, 0)));
    }

    #[test]
    fn a_line_key_skips_the_texts_beside_on_a_row() {
        let texts = Fake::new(&[
            ("name", (0.0, 0.0, 100.0, 20.0)),
            ("value", (100.0, 0.0, 100.0, 20.0)),
            ("below the row", (0.0, 30.0, 200.0, 20.0)),
        ]);
        let mut model = keyed(&texts, pos(0, 2));
        model.extend(&texts, Movement::Line, Direction::Forward);
        assert_eq!(model.focus(), Some(pos(2, 2)));
        model.extend(&texts, Movement::Line, Direction::Backward);
        assert_eq!(model.focus(), Some(pos(1, 0)), "the last text above");
    }

    #[test]
    fn a_line_edge_key_goes_to_the_ends_of_the_focus_line() {
        let texts = Fake::new(&[("first line\nsecond", (0.0, 0.0, 200.0, 40.0))]);
        let mut model = keyed(&texts, pos(0, 3));
        model.extend(&texts, Movement::LineEdge, Direction::Forward);
        assert_eq!(model.focus(), Some(pos(0, 10)));
        // Again: it stays at the end of that line.
        assert!(!model.extend(&texts, Movement::LineEdge, Direction::Forward));
        model.extend(&texts, Movement::LineEdge, Direction::Backward);
        assert_eq!(model.bounds(), Some((pos(0, 0), pos(0, 3))));
        let mut model = keyed(&texts, pos(0, 14));
        model.extend(&texts, Movement::LineEdge, Direction::Backward);
        assert_eq!(model.focus(), Some(pos(0, 11)));
        model.extend(&texts, Movement::LineEdge, Direction::Forward);
        assert_eq!(model.focus(), Some(pos(0, 17)));
    }

    #[test]
    fn paragraph_and_document_keys() {
        let texts = wrapped();
        let mut model = keyed(&texts, pos(1, 3));
        model.extend(&texts, Movement::Paragraph, Direction::Forward);
        assert_eq!(model.focus(), Some(pos(2, 10)), "the wrapped line's end");
        model.extend(&texts, Movement::Paragraph, Direction::Forward);
        assert_eq!(model.focus(), Some(pos(3, 4)));
        model.extend(&texts, Movement::Paragraph, Direction::Backward);
        assert_eq!(model.focus(), Some(pos(3, 0)));
        model.extend(&texts, Movement::Paragraph, Direction::Backward);
        assert_eq!(model.focus(), Some(pos(1, 0)), "the wrapped line's start");
        model.extend(&texts, Movement::Document, Direction::Backward);
        assert_eq!(model.bounds(), Some((pos(0, 0), pos(1, 3))));
        model.extend(&texts, Movement::Document, Direction::Forward);
        assert_eq!(model.bounds(), Some((pos(1, 3), pos(3, 4))));
    }

    #[test]
    fn a_double_clicked_word_extends_from_the_end_the_key_points_to() {
        let texts = column();
        let mut model = SelectionModel::new();
        model.press(&texts, at(56.0, 5.0), 2, false);
        assert_eq!(model.text(&texts), "world");
        model.extend(&texts, Movement::Character, Direction::Backward);
        assert_eq!(model.text(&texts), " world");
        let mut model = SelectionModel::new();
        model.press(&texts, at(56.0, 5.0), 2, false);
        model.extend(&texts, Movement::Character, Direction::Forward);
        assert_eq!(model.bounds(), Some((pos(0, 6), pos(1, 0))));
    }

    #[test]
    fn the_focus_caret_follows_the_keys() {
        let texts = column();
        let mut model = keyed(&texts, pos(1, 3));
        assert_eq!(
            model.focus_caret(&texts),
            Some(bounds(point(px(24.0), px(40.0)), size(px(0.0), px(20.0))))
        );
        model.extend(&texts, Movement::Line, Direction::Forward);
        assert_eq!(
            model.focus_caret(&texts),
            Some(bounds(point(px(24.0), px(60.0)), size(px(0.0), px(20.0))))
        );
    }

    fn wrapped() -> Wrapped {
        Wrapped(
            Fake::new(&[
                ("first line", (0.0, 0.0, 200.0, 20.0)),
                ("a long li", (0.0, 20.0, 200.0, 20.0)),
                ("ne wrapped", (0.0, 40.0, 200.0, 20.0)),
                ("last", (0.0, 60.0, 200.0, 20.0)),
            ]),
            vec![false, false, true, false],
        )
    }

    #[test]
    fn a_copy_joins_a_wrapped_lines_parts_with_nothing_between() {
        let texts = wrapped();
        let mut model = SelectionModel::new();
        model.select_all(&texts);
        assert_eq!(model.text(&texts), "first line\na long line wrapped\nlast");
        // From inside the first part into the second.
        model.press(&texts, at(16.0, 25.0), 1, false);
        model.drag(&texts, at(16.0, 45.0));
        assert_eq!(model.text(&texts), "long line");
    }

    #[test]
    fn a_continued_text_whose_part_before_is_not_selected_starts_the_copy() {
        let texts = wrapped();
        let mut model = SelectionModel::new();
        // From the second part to the last line: no break before the part,
        // one after it.
        model.press(&texts, at(0.0, 45.0), 1, false);
        model.drag(&texts, at(32.0, 65.0));
        assert_eq!(model.text(&texts), "ne wrapped\nlast");
    }

    #[test]
    fn a_triple_click_selects_a_wrapped_line_whole() {
        let texts = wrapped();
        let mut model = SelectionModel::new();
        model.press(&texts, at(16.0, 45.0), 3, false);
        assert_eq!(model.bounds(), Some((pos(1, 0), pos(2, 10))));
        assert_eq!(model.text(&texts), "a long line wrapped");
        // A text that continues none and that none continues: itself.
        model.press(&texts, at(8.0, 5.0), 3, false);
        assert_eq!(model.text(&texts), "first line");
    }

    #[test]
    fn a_double_click_selects_a_word_a_wrap_cut_across_its_parts() {
        let texts = wrapped();
        let mut model = SelectionModel::new();
        // On `li` at the first part's end, and on `ne` at the second's
        // start: the word `line` both times.
        model.press(&texts, at(60.0, 25.0), 2, false);
        assert_eq!(model.text(&texts), "line");
        model.press(&texts, at(8.0, 45.0), 2, false);
        assert_eq!(model.text(&texts), "line");
        // A word that ends where its text does, the next text not
        // continuing it, stays its own.
        model.press(&texts, at(60.0, 5.0), 2, false);
        assert_eq!(model.text(&texts), "line");
        assert_eq!(model.bounds(), Some((pos(0, 6), pos(0, 10))));
    }

    #[test]
    fn two_column_gaps_and_short_sidebar_stay_in_their_column() {
        let texts = Fake::new(&[
            ("Left 1", (12.0, 12.0, 200.0, 40.0)),
            ("Left 2", (12.0, 66.0, 200.0, 40.0)),
            ("Left 3", (12.0, 120.0, 200.0, 40.0)),
            ("Sidebar", (240.0, 20.0, 140.0, 70.0)),
        ]);
        let mut model = SelectionModel::new();
        model.press(&texts, at(20.0, 20.0), 1, false);
        // Gap between Left 1 and Left 2 (vertically overlapping Sidebar):
        // stays at Left 1's end instead of jumping to Sidebar.
        model.drag(&texts, at(80.0, 59.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(0, 6))));
        assert_eq!(model.text(&texts), "eft 1");
        // Entering Left 2 grows monotonically.
        model.drag(&texts, at(80.0, 80.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(1, 6))));
        // Below Left 3 in the left column: stays at Left 3's end.
        model.drag(&texts, at(80.0, 190.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(2, 6))));
        // Dragging right into Sidebar, then straight down into the empty space
        // beneath Sidebar (beside Left 3) and past the bottom: stays at
        // Sidebar's end and never jumps back to Left 3 or shrinks.
        model.drag(&texts, at(280.0, 50.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(3, 5))));
        model.drag(&texts, at(280.0, 140.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(3, 7))));
        model.drag(&texts, at(280.0, 220.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(3, 7))));
    }

    #[test]
    fn absolute_top_badge_does_not_hijack_body_gaps_or_bottom() {
        let texts = Fake::new(&[
            ("Title", (14.0, 14.0, 360.0, 22.0)),
            ("Body 1", (14.0, 50.0, 360.0, 40.0)),
            ("Body 2", (14.0, 104.0, 360.0, 40.0)),
            ("BADGE", (310.0, 15.0, 60.0, 18.0)),
        ]);
        let mut model = SelectionModel::new();
        model.press(&texts, at(20.0, 20.0), 1, false);
        // Gap between Title and Body 1: stays on Title, never flashes BADGE.
        model.drag(&texts, at(100.0, 43.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(0, 5))));
        assert_eq!(model.text(&texts), "itle");
        // Below Body 2: stays on Body 2, never jumps up to BADGE.
        model.drag(&texts, at(100.0, 160.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(2, 6))));
        assert!(!model.text(&texts).contains("BADGE"));
        // Even directly under BADGE's x below Body 2, Body 2 is much nearer.
        model.drag(&texts, at(330.0, 160.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(2, 6))));
    }

    #[test]
    fn wrapped_table_cell_blank_space_does_not_jump_back_to_tall_sibling() {
        let texts = Fake::new(&[
            ("Long wrapped cell", (0.0, 40.0, 200.0, 60.0)),
            ("UIKit", (220.0, 40.0, 100.0, 20.0)),
            ("CoreText", (340.0, 40.0, 100.0, 20.0)),
            ("Next row left", (0.0, 110.0, 200.0, 20.0)),
            ("Views", (220.0, 110.0, 100.0, 20.0)),
        ]);
        let mut model = SelectionModel::new();
        model.press(&texts, at(228.0, 48.0), 1, false);
        // Dragging down into the blank lower half of the UIKit cell (y=75,
        // still vertically inside the tall left cell 40..100): stays at
        // UIKit's end rather than jumping backward to cell 0.
        model.drag(&texts, at(260.0, 75.0));
        assert_eq!(model.bounds(), Some((pos(1, 1), pos(1, 5))));
        assert_eq!(model.text(&texts), "IKit");
    }

    #[test]
    fn a_tall_wrapped_cell_keeps_a_drag_beside_it_in_its_row() {
        // A Markdown table laid out as a TextView draws it: each cell's
        // text as wide as the cell less its padding, the cells of a row
        // as tall as its tallest, whose last cell wraps onto four lines.
        let texts = Fake::new(&[
            ("Name", (12.0, 8.0, 136.0, 20.0)),
            ("Notes", (172.0, 8.0, 236.0, 20.0)),
            ("Alpha", (12.0, 44.0, 136.0, 20.0)),
            ("One\nTwo\nThree\nFour", (172.0, 44.0, 236.0, 80.0)),
            ("Beta", (12.0, 140.0, 136.0, 20.0)),
            ("Five", (172.0, 140.0, 236.0, 20.0)),
        ]);
        let mut model = SelectionModel::new();
        model.press(&texts, at(12.0, 50.0), 1, false);
        // Down the first column through the blank under `Alpha`, still in
        // its row (the cells end at y=132): the selection keeps to `Alpha`
        // and does not reach into the next row's `Beta`.
        for y in [70.0, 90.0, 110.0, 123.0] {
            model.drag(&texts, at(80.0, y));
            assert_eq!(model.bounds(), Some((pos(2, 0), pos(2, 5))), "at y={y}");
            assert_eq!(model.text(&texts), "Alpha", "at y={y}");
        }
        // Into the next row, it reaches it.
        model.drag(&texts, at(36.0, 150.0));
        assert_eq!(model.bounds(), Some((pos(2, 0), pos(4, 3))));
    }

    #[test]
    fn past_the_end_of_a_shorter_row_selects_to_its_end() {
        // A card of key-value rows, each a value and its kind side by
        // side, the first row wider than the ones under it.
        let texts = Fake::new(&[
            ("1,891.5 - 3,026", (0.0, 0.0, 120.0, 20.0)),
            ("Phys", (128.0, 0.0, 32.0, 20.0)),
            ("105 - 592.5", (0.0, 30.0, 88.0, 20.0)),
            ("Ltng", (96.0, 30.0, 32.0, 20.0)),
            ("190 - 280", (0.0, 60.0, 72.0, 20.0)),
            ("Cold", (80.0, 60.0, 32.0, 20.0)),
        ]);
        // From the second row's start, right past its end (under the wider
        // first row's kind, and far beyond it): the whole row, as a browser
        // selects to the end of the line the pointer is beside.
        for x in [136.0, 150.0, 300.0] {
            for y in [32.0, 40.0, 49.0] {
                let mut model = SelectionModel::new();
                model.press(&texts, at(0.0, 40.0), 1, false);
                model.drag(&texts, at(x, y));
                assert_eq!(
                    model.bounds(),
                    Some((pos(2, 0), pos(3, 4))),
                    "at ({x}, {y})"
                );
                assert_eq!(model.text(&texts), "105 - 592.5\tLtng", "at ({x}, {y})");
            }
        }
        // Backwards from the row's end, left past its start: the whole row.
        let mut model = SelectionModel::new();
        model.press(&texts, at(128.0, 40.0), 1, false);
        model.drag(&texts, at(-40.0, 40.0));
        assert_eq!(model.bounds(), Some((pos(2, 0), pos(3, 4))));
        // Below the last row and right of it: to the end of the last row.
        let mut model = SelectionModel::new();
        model.press(&texts, at(0.0, 40.0), 1, false);
        model.drag(&texts, at(300.0, 120.0));
        assert_eq!(model.bounds(), Some((pos(2, 0), pos(5, 4))));
    }

    #[test]
    fn single_column_short_lines_still_hit_their_row_and_bottom() {
        let texts = Fake::new(&[
            ("Hi", (0.0, 0.0, 40.0, 20.0)),
            ("A much wider middle paragraph", (0.0, 30.0, 300.0, 20.0)),
            ("End", (0.0, 60.0, 40.0, 20.0)),
        ]);
        let mut model = SelectionModel::new();
        // Beside the short heading (directly above the wide middle line):
        // stays on the heading's row.
        model.press(&texts, at(0.0, 10.0), 1, false);
        model.drag(&texts, at(150.0, 10.0));
        assert_eq!(model.bounds(), Some((pos(0, 0), pos(0, 2))));
        // Below the short last line, under the wide middle line's right half:
        // still reaches the short last line's end.
        model.drag(&texts, at(150.0, 120.0));
        assert_eq!(model.bounds(), Some((pos(0, 0), pos(2, 3))));
    }

    #[test]
    fn margins_and_short_column_lines_stay_in_nearest_column() {
        let texts = Fake::new(&[
            ("Apple", (20.0, 12.0, 50.0, 20.0)),
            ("Banana", (20.0, 48.0, 60.0, 20.0)),
            ("Cherry", (20.0, 84.0, 60.0, 20.0)),
            ("Sidebar", (300.0, 12.0, 120.0, 50.0)),
        ]);
        let mut model = SelectionModel::new();
        model.press(&texts, at(28.0, 20.0), 1, false);
        // Left margin across the gap between Apple and Banana: stays on Apple.
        model.drag(&texts, at(4.0, 38.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(0, 5))));
        // Empty space to the right of short left-column lines (still far
        // closer to Left than Sidebar): stays on Apple instead of Sidebar.
        model.drag(&texts, at(120.0, 38.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(0, 5))));
        // Right margin below Sidebar (beside Cherry): stays on Sidebar.
        model.drag(&texts, at(340.0, 30.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(3, 5))));
        model.drag(&texts, at(440.0, 92.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(3, 7))));
    }

    #[test]
    fn full_width_header_and_footer_around_two_columns_stay_monotonic() {
        let texts = Fake::new(&[
            ("Header", (0.0, 0.0, 500.0, 20.0)),
            ("Left 1", (0.0, 40.0, 200.0, 40.0)),
            ("Left 2", (0.0, 100.0, 200.0, 80.0)),
            ("Right", (300.0, 40.0, 200.0, 60.0)),
            ("Footer", (0.0, 200.0, 500.0, 20.0)),
        ]);
        let mut model = SelectionModel::new();
        model.press(&texts, at(10.0, 10.0), 1, false);
        // Gutter near Left 2 (20px from Left 2, 80px from Right) stays on Left 2.
        model.drag(&texts, at(220.0, 140.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(2, 6))));
        // Dragging down Right into the space below Right transitions smoothly
        // from Right to Footer without shrinking back to Left 2.
        model.drag(&texts, at(350.0, 70.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(3, 5))));
        model.drag(&texts, at(350.0, 130.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(3, 5))));
        model.drag(&texts, at(350.0, 180.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(4, 0))));
    }

    #[test]
    fn full_width_header_does_not_pull_sibling_column_into_narrow_right_column() {
        let texts = Fake::new(&[
            ("Full-width Header", (16.0, 12.0, 420.0, 22.0)),
            ("Left column item 1", (16.0, 50.0, 190.0, 36.0)),
            ("Left column item 2", (16.0, 98.0, 190.0, 24.0)),
            ("Left column item 3", (16.0, 134.0, 190.0, 44.0)),
            ("Right", (280.0, 50.0, 56.0, 48.0)),
        ]);
        let mut model = SelectionModel::new();
        model.press(&texts, at(288.0, 66.0), 1, false);
        // Dragging into the empty right-column margin under the full-width
        // header stays on `Right` instead of pulling in `Left column item 2/3`.
        for y in [126.0, 129.0, 132.0, 156.0] {
            model.drag(&texts, at(356.0, y));
            assert_eq!(model.bounds(), Some((pos(4, 1), pos(4, 5))), "at y={y}");
            assert_eq!(model.text(&texts), "ight", "at y={y}");
        }
    }

    #[test]
    fn dragging_below_a_multi_column_table_reaches_the_last_cell() {
        let texts = Fake::new(&[
            ("Column A", (16.0, 20.0, 160.0, 24.0)),
            ("Column B", (200.0, 20.0, 160.0, 24.0)),
            ("Row 1 Left", (16.0, 58.0, 160.0, 24.0)),
            ("Row 1 Right", (200.0, 58.0, 160.0, 24.0)),
            ("Row 2 Left", (16.0, 96.0, 160.0, 24.0)),
            ("Row 2 Right", (200.0, 96.0, 160.0, 24.0)),
        ]);
        let mut model = SelectionModel::new();
        model.press(&texts, at(24.0, 32.0), 1, false);
        model.drag(&texts, at(80.0, 156.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(5, 11))));
        assert_eq!(
            model.text(&texts),
            "olumn A\tColumn B\nRow 1 Left\tRow 1 Right\nRow 2 Left\tRow 2 Right"
        );
    }

    #[test]
    fn same_bottom_side_by_side_texts_under_wide_title_keep_right_text() {
        let texts = Fake::new(&[
            (
                "Wide section title above two tags",
                (16.0, 20.0, 360.0, 24.0),
            ),
            ("Status:", (16.0, 60.0, 64.0, 24.0)),
            ("Ready", (96.0, 60.0, 56.0, 24.0)),
            ("Next paragraph below", (16.0, 140.0, 240.0, 24.0)),
        ]);
        let mut model = SelectionModel::new();
        model.press(&texts, at(24.0, 32.0), 1, false);
        // Gap to the right of `Ready` (still under the wide title): reaches
        // `Ready`'s end instead of dropping back to `Status:`.
        model.drag(&texts, at(230.0, 96.0));
        assert_eq!(model.bounds(), Some((pos(0, 1), pos(2, 5))));
        assert_eq!(
            model.text(&texts),
            "ide section title above two tags\nStatus:\tReady"
        );
    }

    #[test]
    fn reading_order_matches_pairwise_reference_across_edge_cases() {
        fn reference(runs: &[(Bounds<Points>, Range<usize>)]) -> Option<Vec<usize>> {
            let runs: Vec<_> = runs.iter().filter(|(_, r)| !r.is_empty()).collect();
            let stacked = runs.iter().enumerate().all(|(i, (a, _))| {
                runs[i + 1..]
                    .iter()
                    .all(|(b, _)| a.bottom() <= b.top() || b.bottom() <= a.top())
            });
            let mut order: Vec<usize> = (0..runs.len()).collect();
            if stacked {
                order.sort_by(|&a, &b| {
                    runs[a]
                        .0
                        .top()
                        .partial_cmp(&runs[b].0.top())
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            }
            if order.iter().enumerate().all(|(i, &o)| i == o) {
                return None;
            }
            Some(order.into_iter().flat_map(|i| runs[i].1.clone()).collect())
        }

        type Run = (Bounds<Points>, Range<usize>);
        let f = |y: f32, h: f32| bounds(point(px(0.0), px(y)), size(px(100.0), px(h)));
        let cases: &[(&str, Vec<Run>)] = &[
            ("empty", vec![]),
            (
                "only_empty_ranges",
                vec![(f(20.0, 10.0), 0..0), (f(0.0, 10.0), 0..0)],
            ),
            ("single", vec![(f(10.0, 20.0), 0..3)]),
            ("single_nan", vec![(f(f32::NAN, 10.0), 0..2)]),
            (
                "non_adjacent_overlap",
                vec![
                    (f(0.0, 10.0), 0..1),
                    (f(20.0, 10.0), 1..2),
                    (f(5.0, 10.0), 2..3),
                ],
            ),
            (
                "zero_height_after_tall_same_top_in_order",
                vec![(f(10.0, 10.0), 0..1), (f(10.0, 0.0), 1..2)],
            ),
            (
                "zero_height_before_tall_same_top_in_order",
                vec![(f(10.0, 0.0), 0..1), (f(10.0, 10.0), 1..2)],
            ),
            (
                "zero_height_after_tall_same_top_reordered_preserves_stability",
                vec![
                    (f(10.0, 10.0), 0..2),
                    (f(10.0, 0.0), 2..3),
                    (f(0.0, 5.0), 3..4),
                ],
            ),
            (
                "zero_height_before_tall_same_top_reordered",
                vec![
                    (f(10.0, 0.0), 0..1),
                    (f(10.0, 10.0), 1..3),
                    (f(0.0, 5.0), 3..4),
                ],
            ),
            (
                "zero_height_tie_with_overlapping_third",
                vec![
                    (f(10.0, 10.0), 0..1),
                    (f(10.0, 0.0), 1..2),
                    (f(15.0, 10.0), 2..3),
                ],
            ),
            (
                "two_tall_same_top_with_earlier_third",
                vec![
                    (f(10.0, 10.0), 0..1),
                    (f(10.0, 5.0), 1..2),
                    (f(0.0, 5.0), 2..3),
                ],
            ),
            (
                "neg_zero_and_pos_zero_stability",
                vec![
                    (f(0.0, 0.0), 0..1),
                    (f(-0.0, 10.0), 1..2),
                    (f(-10.0, 5.0), 2..3),
                ],
            ),
            (
                "negative_height_degenerate",
                vec![(f(50.0, -10.0), 0..1), (f(10.0, 10.0), 1..2)],
            ),
            (
                "nan_height_stacked_below",
                vec![(f(20.0, f32::NAN), 0..1), (f(0.0, 10.0), 1..2)],
            ),
            (
                "nan_top",
                vec![(f(0.0, 10.0), 0..1), (f(f32::NAN, 10.0), 1..2)],
            ),
            (
                "infinities",
                vec![(f(10.0, 5.0), 0..1), (f(f32::NEG_INFINITY, 0.0), 1..2)],
            ),
        ];
        for (name, runs) in cases {
            assert_eq!(reading_order(runs), reference(runs), "case {name}");
        }

        // Randomized equivalence check across 500 cases.
        let mut seed = 0x5EED_CAFE_1234_5678u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for case in 0..500 {
            let count = (next() % 10) as usize;
            let mut runs = Vec::with_capacity(count);
            let mut cursor = 0usize;
            for _ in 0..count {
                let len = match next() % 5 {
                    0 => 0,
                    1 => 2,
                    _ => 1,
                };
                let top = ((next() % 12) as f32 - 2.0) * 5.0;
                let h = match next() % 6 {
                    0 => 0.0,
                    1 => 5.0,
                    2 => 10.0,
                    _ => 4.0,
                };
                runs.push((f(top, h), cursor..cursor + len));
                cursor += len;
            }
            assert_eq!(
                reading_order(&runs),
                reference(&runs),
                "random case {case}: {runs:?}"
            );
        }
    }

    #[test]
    fn unit_at_matches_across_continued_segments_and_unicode() {
        // Single-text fast path: ASCII, CJK, emoji surrogate pairs, line end, empty.
        let single = Fake::new(&[
            ("hello 世界 😀world", (0.0, 0.0, 300.0, 20.0)),
            ("", (0.0, 20.0, 300.0, 20.0)),
        ]);
        assert_eq!(
            unit_at(&single, pos(0, 2), Unit::Word),
            (pos(0, 0), pos(0, 5))
        );
        assert_eq!(
            unit_at(&single, pos(0, 6), Unit::Word),
            (pos(0, 6), pos(0, 7))
        );
        // Emoji at UTF-16 offset 9..11, "world" at 11..16; end of text selects "world".
        assert_eq!(
            unit_at(&single, pos(0, 9), Unit::Word),
            (pos(0, 9), pos(0, 11))
        );
        assert_eq!(
            unit_at(&single, pos(0, 16), Unit::Word),
            (pos(0, 11), pos(0, 16))
        );
        assert_eq!(
            unit_at(&single, pos(1, 0), Unit::Word),
            (pos(1, 0), pos(1, 0))
        );

        // Multi-segment continued line with emoji and an empty middle segment.
        let wrapped = Wrapped(
            Fake::new(&[
                ("pre https://ex", (0.0, 0.0, 120.0, 20.0)),
                ("", (0.0, 20.0, 120.0, 20.0)),
                ("ample.com/a-b 😀tail", (0.0, 40.0, 160.0, 20.0)),
            ]),
            vec![false, true, true],
        );
        assert_eq!(
            unit_at(&wrapped, pos(0, 13), Unit::Token),
            (pos(0, 4), pos(2, 13))
        );
        assert_eq!(
            unit_at(&wrapped, pos(0, 14), Unit::Word),
            (pos(0, 12), pos(2, 5))
        );
        assert_eq!(
            unit_at(&wrapped, pos(2, 20), Unit::Word),
            (pos(2, 16), pos(2, 20))
        );
    }

    #[test]
    fn copied_utf16_len_matches_copied_text() {
        let mut plain_ascii = AttributedText::default();
        plain_ascii.push("Hello, world! 123", crate::ResolvedTextStyle::default());

        let mut unicode = AttributedText::default();
        unicode.push("a😀中🚀b", crate::ResolvedTextStyle::default());

        let mut attachments_only = AttributedText::default();
        attachments_only.push("a\u{FFFC}😀\u{FFFC}b", crate::ResolvedTextStyle::default());

        let mut with_copies_and_hidden = AttributedText::default();
        let shown = crate::ResolvedTextStyle::default();
        let hidden = crate::ResolvedTextStyle {
            hidden: true,
            ..Default::default()
        };
        with_copies_and_hidden.push("a", shown);
        with_copies_and_hidden.push("\u{FFFC}x", hidden);
        with_copies_and_hidden.push("😀\u{FFFC}", shown);
        with_copies_and_hidden.push("\u{FFFC}", shown);
        with_copies_and_hidden.push("hide", hidden);
        with_copies_and_hidden.push("z", shown);
        with_copies_and_hidden.copy_texts = vec![
            crate::text::AttachmentCopyText {
                index: 1,
                text: "hidden_copy".into(),
            },
            crate::text::AttachmentCopyText {
                index: 5,
                text: "$x^2$🚀".into(),
            },
        ];

        for (name, text) in [
            ("ascii", &plain_ascii),
            ("unicode", &unicode),
            ("attachments_only", &attachments_only),
            ("copies_and_hidden", &with_copies_and_hidden),
        ] {
            let max = utf16_len(&text.text) + 2;
            for start in 0..=max {
                for end in 0..=max {
                    let expected = utf16_len(&text.copied_text(start..end));
                    let actual = text.copied_utf16_len(start..end);
                    assert_eq!(actual, expected, "{name} range {start}..{end}");
                }
            }
        }
    }

    #[test]
    fn copy_offset_matches_model_text_across_layouts_and_rich_texts() {
        fn reference(texts: &impl SelectionTexts, pos: TextPosition) -> u32 {
            if texts.is_empty() || (pos.text == 0 && pos.offset == 0) {
                return 0;
            }
            let copied = |to: TextPosition| {
                let before = SelectionModel {
                    anchor: Some(TextPosition { text: 0, offset: 0 }),
                    focus: Some(to),
                    ..SelectionModel::default()
                };
                utf16_len(&before.text(texts))
            };
            if pos.offset > 0 || pos.text >= texts.len() {
                return copied(pos);
            }
            let end = utf16_len(texts.content(pos.text));
            if end > 0 {
                let own = SelectionModel {
                    anchor: Some(pos),
                    focus: Some(TextPosition::new(pos.text, end)),
                    ..SelectionModel::default()
                };
                return copied(TextPosition::new(pos.text, end)) - utf16_len(&own.text(texts));
            }
            match copied(pos) {
                0 => 0,
                len => len + 1,
            }
        }

        struct ComplexEntry {
            text: AttributedText,
            frame: Bounds<Points>,
            continues: bool,
            marker: Option<&'static str>,
        }
        struct Complex {
            entries: Vec<ComplexEntry>,
            expose_attributed: bool,
        }
        impl SelectionTexts for Complex {
            fn len(&self) -> usize {
                self.entries.len()
            }
            fn content(&self, i: usize) -> &str {
                &self.entries[i].text.text
            }
            fn copied(&self, i: usize, range: Range<u32>) -> String {
                self.entries[i].text.copied_text(range)
            }
            fn attributed(&self, i: usize) -> Option<&AttributedText> {
                self.expose_attributed.then_some(&self.entries[i].text)
            }
            fn frame(&self, i: usize) -> Bounds<Points> {
                self.entries[i].frame
            }
            fn offset_at(&self, _: usize, _: Point<Points>) -> u32 {
                0
            }
            fn continues(&self, i: usize) -> bool {
                self.entries[i].continues
            }
            fn marker(&self, i: usize) -> Option<&str> {
                self.entries[i].marker
            }
        }

        let plain = |s: &str| {
            let mut t = AttributedText::default();
            t.push(s, crate::ResolvedTextStyle::default());
            t
        };
        let mut rich_hidden_attach = AttributedText::default();
        rich_hidden_attach.push("A", crate::ResolvedTextStyle::default());
        rich_hidden_attach.push(
            "secret",
            crate::ResolvedTextStyle {
                hidden: true,
                ..Default::default()
            },
        );
        rich_hidden_attach.push("\u{FFFC}😀", crate::ResolvedTextStyle::default());
        rich_hidden_attach
            .copy_texts
            .push(crate::text::AttachmentCopyText {
                index: 7,
                text: "[img]".into(),
            });

        let fr = |x: f32, y: f32, w: f32, h: f32| bounds(point(px(x), px(y)), size(px(w), px(h)));
        let make_entries = || {
            vec![
                // Leading empty text
                ComplexEntry {
                    text: plain(""),
                    frame: fr(0.0, 0.0, 200.0, 20.0),
                    continues: false,
                    marker: None,
                },
                // Bullet item with marker
                ComplexEntry {
                    text: plain("First item"),
                    frame: fr(20.0, 30.0, 200.0, 20.0),
                    continues: false,
                    marker: Some("•"),
                },
                // Continuation of bullet item
                ComplexEntry {
                    text: plain(" continued"),
                    frame: fr(20.0, 50.0, 200.0, 20.0),
                    continues: true,
                    marker: None,
                },
                // Empty text between non-empty texts (with block gap)
                ComplexEntry {
                    text: plain(""),
                    frame: fr(0.0, 90.0, 200.0, 20.0),
                    continues: false,
                    marker: None,
                },
                // Rich text with hidden span, attachment copy_text, and emoji (block gap above)
                ComplexEntry {
                    text: rich_hidden_attach.clone(),
                    frame: fr(0.0, 130.0, 200.0, 20.0),
                    continues: false,
                    marker: Some("2."),
                },
                // Table row with block gap above: cell 1 and cell 2 share a row
                ComplexEntry {
                    text: plain("Col1"),
                    frame: fr(0.0, 170.0, 80.0, 20.0),
                    continues: false,
                    marker: None,
                },
                ComplexEntry {
                    text: plain("Col2"),
                    frame: fr(100.0, 170.0, 80.0, 20.0),
                    continues: false,
                    marker: None,
                },
                // Single-cell row with block gap after 2-cell row (no blank line!)
                ComplexEntry {
                    text: plain("After table"),
                    frame: fr(0.0, 210.0, 200.0, 20.0),
                    continues: false,
                    marker: None,
                },
                // Attachment-only non-empty content whose copied() is empty, with marker
                ComplexEntry {
                    text: plain("\u{FFFC}"),
                    frame: fr(0.0, 250.0, 200.0, 20.0),
                    continues: false,
                    marker: Some("-"),
                },
                // Trailing empty texts
                ComplexEntry {
                    text: plain(""),
                    frame: fr(0.0, 290.0, 200.0, 20.0),
                    continues: false,
                    marker: None,
                },
                ComplexEntry {
                    text: plain(""),
                    frame: fr(0.0, 330.0, 200.0, 20.0),
                    continues: false,
                    marker: None,
                },
            ]
        };

        for expose_attributed in [true, false] {
            let texts = Complex {
                entries: make_entries(),
                expose_attributed,
            };
            for t in 0..=texts.len() {
                let max_off = if t < texts.len() {
                    utf16_len(texts.content(t)) + 2
                } else {
                    2
                };
                for off in 0..=max_off {
                    let p = pos(t, off);
                    assert_eq!(
                        copy_offset(&texts, p),
                        reference(&texts, p),
                        "expose_attributed={expose_attributed}, pos={p:?}"
                    );
                }
            }
        }

        // Edge case: all empty texts, and attachment-only followed by empty text.
        let all_empty = Fake::new(&[
            ("", (0.0, 0.0, 100.0, 20.0)),
            ("", (0.0, 30.0, 100.0, 20.0)),
        ]);
        for t in 0..=2 {
            for off in 0..=2 {
                let p = pos(t, off);
                assert_eq!(copy_offset(&all_empty, p), reference(&all_empty, p));
            }
        }
        let attach_then_empty = Fake::new(&[
            ("\u{FFFC}", (0.0, 0.0, 100.0, 20.0)),
            ("", (0.0, 30.0, 100.0, 20.0)),
        ]);
        for t in 0..=2 {
            for off in 0..=2 {
                let p = pos(t, off);
                assert_eq!(
                    copy_offset(&attach_then_empty, p),
                    reference(&attach_then_empty, p)
                );
            }
        }
    }

    #[test]
    #[ignore]
    fn bench_selection_hot_paths() {
        use std::{hint::black_box, time::Instant};

        fn bench_us(label: &str, min_iters: usize, mut f: impl FnMut()) {
            // Warmup once
            f();
            let mut samples = Vec::new();
            let mut batch = 1usize;
            // Calibrate batch size so each sample takes at least ~5 ms
            loop {
                let start = Instant::now();
                for _ in 0..batch {
                    f();
                }
                let elapsed = start.elapsed();
                if elapsed.as_micros() >= 5_000 || batch >= 100_000 {
                    samples.push(elapsed.as_secs_f64() * 1e6 / batch as f64);
                    break;
                }
                batch = (batch * 4).min(100_000);
            }
            let target_samples = min_iters.max(7);
            for _ in 1..target_samples {
                let start = Instant::now();
                for _ in 0..batch {
                    f();
                }
                let elapsed = start.elapsed();
                samples.push(elapsed.as_secs_f64() * 1e6 / batch as f64);
            }
            samples.sort_by(|a, b| a.total_cmp(b));
            let median = samples[samples.len() / 2];
            let min = samples[0];
            eprintln!(
                "{label:<46} median={median:>10.3} us  min={min:>10.3} us  (batch={batch}, n={})",
                samples.len()
            );
        }

        let frame = |x: f32, y: f32, h: f32| bounds(point(px(x), px(y)), size(px(300.0), px(h)));

        for &n in &[500usize, 2_000, 5_000, 20_000] {
            let in_order: Vec<_> = (0..n)
                .map(|i| (frame(0.0, i as f32 * 24.0, 20.0), i..i + 1))
                .collect();
            bench_us(&format!("reading_order/stacked_in_order/{n}"), 7, || {
                black_box(reading_order(black_box(&in_order)));
            });
        }

        for &n in &[500usize, 2_000, 5_000, 20_000] {
            // Recycled cells: rotated by n/3 so every cell is stacked but out of mount order.
            let rotated: Vec<_> = (0..n)
                .map(|i| {
                    let row = (i + n / 3) % n;
                    (frame(0.0, row as f32 * 24.0, 20.0), i..i + 1)
                })
                .collect();
            bench_us(&format!("reading_order/stacked_recycled/{n}"), 7, || {
                black_box(reading_order(black_box(&rotated)));
            });
        }

        for &n in &[500usize, 2_000, 20_000] {
            let row: Vec<_> = (0..n)
                .map(|i| (frame(i as f32 * 40.0, 0.0, 20.0), i..i + 1))
                .collect();
            bench_us(&format!("reading_order/horizontal_row/{n}"), 7, || {
                black_box(reading_order(black_box(&row)));
            });
        }

        // unit_at: single text vs long continued wrapped line
        let single = Fake::new(&[(
            "The quick brown fox jumps over the lazy dog in a selectable view paragraph.",
            (0.0, 0.0, 600.0, 20.0),
        )]);
        bench_us("unit_at/single_text_word", 9, || {
            black_box(unit_at(black_box(&single), pos(0, 22), Unit::Word));
        });

        for &segs in &[200usize, 1_000, 4_000] {
            let parts: Vec<(&str, Frame, bool)> = (0..segs)
                .map(|i| {
                    (
                        "segment_word_16 ",
                        (0.0, i as f32 * 20.0, 200.0, 20.0),
                        i > 0,
                    )
                })
                .collect();
            let wrapped = Wrapped(
                Fake::new(&parts.iter().map(|&(s, f, _)| (s, f)).collect::<Vec<_>>()),
                parts.iter().map(|&(_, _, c)| c).collect(),
            );
            let mid = TextPosition::new(segs / 2, 4);
            bench_us(&format!("unit_at/continued_segments/{segs}"), 7, || {
                black_box(unit_at(black_box(&wrapped), mid, Unit::Word));
            });
        }

        // copy_offset on Rich (AttributedText, production path on macOS/Linux/Windows/iOS/CellTexts)
        for &n in &[500usize, 2_000, 5_000] {
            let items: Vec<_> = (0..n)
                .map(|i| {
                    let s = format!("Message #{i}: This is a selectable chat line with text.");
                    let mut t = AttributedText::default();
                    t.push(&s, crate::ResolvedTextStyle::default());
                    (t, if i % 5 == 0 { Some("•") } else { None })
                })
                .collect();
            let rich_texts = Rich(items, 10.0);
            bench_us(&format!("copy_offset/rich_ascii_start/{n}"), 7, || {
                black_box(copy_offset(black_box(&rich_texts), pos(n - 1, 0)));
            });
            bench_us(&format!("copy_offset/rich_ascii_mid/{n}"), 7, || {
                black_box(copy_offset(black_box(&rich_texts), pos(n - 1, 15)));
            });
        }

        {
            let n = 2_000usize;
            let items: Vec<_> = (0..n)
                .map(|i| {
                    let s = format!("第{i}条消息：你好世界 😀 这是一段中文和emoji混合的测试文本");
                    let mut t = AttributedText::default();
                    t.push(&s, crate::ResolvedTextStyle::default());
                    (t, None)
                })
                .collect();
            let rich_cjk = Rich(items, 10.0);
            bench_us("copy_offset/rich_cjk_start/2000", 7, || {
                black_box(copy_offset(black_box(&rich_cjk), pos(n - 1, 0)));
            });
            bench_us("copy_offset/rich_cjk_mid/2000", 7, || {
                black_box(copy_offset(black_box(&rich_cjk), pos(n - 1, 12)));
            });
        }

        {
            let n = 2_000usize;
            let owned: Vec<String> = (0..n)
                .map(|i| format!("Message #{i}: This is a selectable chat line with text."))
                .collect();
            let spec: Vec<(&str, Frame)> = owned
                .iter()
                .enumerate()
                .map(|(i, s)| (s.as_str(), (0.0, i as f32 * 30.0, 400.0, 20.0)))
                .collect();
            let fake_texts = Fake::new(&spec);
            bench_us("copy_offset/fake_non_attr_start/2000", 7, || {
                black_box(copy_offset(black_box(&fake_texts), pos(n - 1, 0)));
            });
            bench_us("copy_offset/fake_non_attr_mid/2000", 7, || {
                black_box(copy_offset(black_box(&fake_texts), pos(n - 1, 15)));
            });
        }
    }

    struct HitFramed(Fake, Vec<(Points, Points)>);

    impl SelectionTexts for HitFramed {
        fn len(&self) -> usize {
            self.0.len()
        }

        fn content(&self, i: usize) -> &str {
            self.0.content(i)
        }

        fn frame(&self, i: usize) -> Bounds<Points> {
            self.0.frame(i)
        }

        fn hit_frame(&self, i: usize) -> Bounds<Points> {
            expand_hit_frame(self.0.frame(i), self.1[i])
        }

        fn offset_at(&self, i: usize, point: Point<Points>) -> u32 {
            self.0.offset_at(i, point)
        }
    }

    #[test]
    fn auto_margin_hit_frames_keep_aligned_table_cell_selection_inside_the_cell() {
        // Three-column table: left [12..110], center [134..554], right [578..948].
        // Short centered/right-aligned texts keep their natural width with auto margins
        // filling the rest of their cell.
        let spec: &[(&str, Frame)] = &[
            ("a", (12.0, 0.0, 8.0, 20.0)),
            ("C", (340.0, 0.0, 8.0, 20.0)),
            ("1", (940.0, 0.0, 8.0, 20.0)),
            ("long wrap", (12.0, 40.0, 72.0, 20.0)),
            (
                "This centered cell wraps narrow",
                (134.0, 40.0, 420.0, 60.0),
            ),
            (
                "This right cell wraps ending 42",
                (578.0, 40.0, 370.0, 60.0),
            ),
            ("link", (12.0, 120.0, 32.0, 20.0)),
            ("centered link", (292.0, 120.0, 104.0, 20.0)),
            ("right link", (868.0, 120.0, 80.0, 20.0)),
        ];
        let margins = vec![
            (Points::ZERO, Points::ZERO),
            (Points(206.0), Points(206.0)),
            (Points(362.0), Points::ZERO),
            (Points::ZERO, Points::ZERO),
            (Points::ZERO, Points::ZERO),
            (Points::ZERO, Points::ZERO),
            (Points::ZERO, Points::ZERO),
            (Points(158.0), Points(158.0)),
            (Points(290.0), Points::ZERO),
        ];
        let raw = Fake::new(spec);
        let texts = HitFramed(Fake::new(spec), margins);

        // Without hit_frame, dragging or double-clicking the empty left of an aligned cell
        // falls through to the row above or the neighboring column.
        let mut raw_model = SelectionModel::new();
        raw_model.press(&raw, at(150.0, 130.0), 2, false);
        assert_eq!(raw_model.text(&raw), "narrow");
        raw_model.press(&raw, at(590.0, 10.0), 2, false);
        assert_eq!(raw_model.text(&raw), "C");

        // 1. Drag from the empty left of "centered link" across its text.
        let mut model = SelectionModel::new();
        model.press(&texts, at(150.0, 130.0), 1, false);
        model.drag(&texts, at(410.0, 130.0));
        assert_eq!(model.text(&texts), "centered link");

        // 2. Drag from inside "link" into the empty left of "centered link".
        model.press(&texts, at(20.0, 130.0), 1, false);
        model.drag(&texts, at(150.0, 130.0));
        assert_eq!(model.text(&texts), "ink");

        // 3. Double-click the empty left of "centered link".
        model.press(&texts, at(150.0, 130.0), 2, false);
        assert_eq!(model.text(&texts), "centered");

        // 4. Double-click the empty left of "1".
        model.press(&texts, at(590.0, 10.0), 2, false);
        assert_eq!(model.text(&texts), "1");

        // 5. Drag from the empty left of "right link" across its text.
        model.press(&texts, at(590.0, 130.0), 1, false);
        model.drag(&texts, at(948.0, 130.0));
        assert_eq!(model.text(&texts), "right link");
    }

    #[test]
    fn auto_margin_hit_frame_does_not_cover_text_drawn_over_its_empty_space() {
        // Header with absolute "Back" at x=[8..40] drawn before centered "Title" at
        // x=[280..320] whose mx(auto) expands its hit_frame across [0..600].
        let spec: &[(&str, Frame)] = &[
            ("Back", (8.0, 0.0, 32.0, 20.0)),
            ("Title", (280.0, 0.0, 40.0, 20.0)),
        ];
        let margins = vec![(Points::ZERO, Points::ZERO), (Points(280.0), Points(280.0))];
        let texts = HitFramed(Fake::new(spec), margins);

        // Drag across "Back".
        let mut model = SelectionModel::new();
        model.press(&texts, at(8.0, 10.0), 1, false);
        model.drag(&texts, at(40.0, 10.0));
        assert_eq!(model.text(&texts), "Back");

        // Drag across the first half of "Back".
        model.press(&texts, at(8.0, 10.0), 1, false);
        model.drag(&texts, at(24.0, 10.0));
        assert_eq!(model.text(&texts), "Ba");

        // Double-click inside "Back".
        model.press(&texts, at(16.0, 10.0), 2, false);
        assert_eq!(model.text(&texts), "Back");

        // Dragging right-to-left on "Back" ending 4pt past its left edge keeps "Back".
        model.press(&texts, at(40.0, 10.0), 1, false);
        model.drag(&texts, at(4.0, 10.0));
        assert_eq!(model.text(&texts), "Back");

        // Dragging from the middle of "Back" to 4pt past its left edge selects "Ba".
        model.press(&texts, at(24.0, 10.0), 1, false);
        model.drag(&texts, at(4.0, 10.0));
        assert_eq!(model.text(&texts), "Ba");

        // Dragging left-to-right starting 4pt before "Back" selects "Back".
        model.press(&texts, at(4.0, 10.0), 1, false);
        model.drag(&texts, at(40.0, 10.0));
        assert_eq!(model.text(&texts), "Back");

        // Double-clicking 4pt beside "Back" selects "Back", not "Title".
        model.press(&texts, at(4.0, 10.0), 2, false);
        assert_eq!(model.text(&texts), "Back");
        model.press(&texts, at(44.0, 10.0), 2, false);
        assert_eq!(model.text(&texts), "Back");

        // Drag from empty space nearer "Title" across "Title" still selects "Title".
        model.press(&texts, at(200.0, 10.0), 1, false);
        model.drag(&texts, at(320.0, 10.0));
        assert_eq!(model.text(&texts), "Title");

        // Two stacked short lines beside a taller centered title: vertical distance
        // breaks the horizontal tie so hits beside the lower line stay on it.
        let stacked_spec: &[(&str, Frame)] = &[
            ("Name", (8.0, 0.0, 40.0, 18.0)),
            ("Role", (8.0, 22.0, 40.0, 18.0)),
            ("Title", (240.0, 0.0, 80.0, 40.0)),
        ];
        let stacked_margins = vec![
            (Points::ZERO, Points::ZERO),
            (Points::ZERO, Points::ZERO),
            (Points(240.0), Points(240.0)),
        ];
        let stacked = HitFramed(Fake::new(stacked_spec), stacked_margins);
        let mut stacked_model = SelectionModel::new();
        stacked_model.press(&stacked, at(48.0, 30.0), 1, false);
        stacked_model.drag(&stacked, at(4.0, 30.0));
        assert_eq!(stacked_model.text(&stacked), "Role");
        stacked_model.press(&stacked, at(4.0, 30.0), 2, false);
        assert_eq!(stacked_model.text(&stacked), "Role");
    }
}
