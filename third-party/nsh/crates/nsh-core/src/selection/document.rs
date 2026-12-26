//! A selection over a document of which only the lines in view are mounted
//! (`DiffView`'s code).
//!
//! The area's view carries every line ([`SelectionDocument`],
//! [`SelectionTexts::document`]) and each mounted text names the one it
//! shows ([`SelectionTexts::document_line`]). The selection itself is then
//! kept in the document ([`Whole`]): its texts are the document's lines, so
//! Select All, a copy, and an end that scrolled out of view cover lines no
//! view shows. The model's own ends are where that selection meets the
//! mounted texts ([`SelectionModel::project`]), which is all the backends
//! draw, hit-test and scroll by.

use std::{
    collections::BTreeMap,
    fmt,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
        atomic::{AtomicI32, Ordering},
    },
};

use super::*;

/// The lines a selectable view shows a part of: what a copy takes them
/// from. Cheap to clone; equal when it is the same document.
#[doc(hidden)]
#[derive(Clone)]
pub struct SelectionDocument(Arc<Document>);

struct Document {
    sources: Vec<Arc<str>>,
    lines: Vec<DocumentLine>,
    /// Its number in [`TOKENS`], once asked for.
    token: OnceLock<i32>,
}

/// The documents a platform's other language names by a number
/// ([`SelectionDocument::token`]).
static TOKENS: Mutex<BTreeMap<i32, Weak<Document>>> = Mutex::new(BTreeMap::new());

fn tokens() -> MutexGuard<'static, BTreeMap<i32, Weak<Document>>> {
    TOKENS.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for Document {
    fn drop(&mut self) {
        if let Some(token) = self.token.get() {
            tokens().remove(token);
        }
    }
}

/// One line of a [`SelectionDocument`].
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocumentLine {
    /// What the mounted text names it by, ascending over the lines.
    pub id: u32,
    /// What it is in another version of the document: a selection's ends
    /// stay on the lines with their keys and text.
    pub key: u32,
    /// The source its text is in, and its UTF-8 bytes there, exactly as
    /// the mounted text shows them.
    pub source: u32,
    /// Where it starts.
    pub start: u32,
    /// Where it ends.
    pub end: u32,
}

impl SelectionDocument {
    /// The document of `lines`, whose texts are in `sources`.
    pub fn new(sources: Vec<Arc<str>>, lines: Vec<DocumentLine>) -> Self {
        Self(Arc::new(Document {
            sources,
            lines,
            token: OnceLock::new(),
        }))
    }

    /// A number (above 0) that names the document while it lives, for a
    /// platform whose views are another language's (Android's).
    pub fn token(&self) -> i32 {
        static NEXT: AtomicI32 = AtomicI32::new(1);
        *self.0.token.get_or_init(|| {
            let token = NEXT.fetch_add(1, Ordering::Relaxed);
            tokens().insert(token, Arc::downgrade(&self.0));
            token
        })
    }

    /// The document `token` names, while it lives.
    pub fn from_token(token: i32) -> Option<Self> {
        // The lock ends first: dropping the last handle takes it too.
        let document = tokens().get(&token)?.upgrade();
        document.map(Self)
    }

    /// How many lines it has.
    pub fn len(&self) -> usize {
        self.0.lines.len()
    }

    /// Whether it has no line.
    pub fn is_empty(&self) -> bool {
        self.0.lines.is_empty()
    }

    /// Line `i`'s text ("" when the document has none).
    pub fn line(&self, i: usize) -> &str {
        self.0
            .lines
            .get(i)
            .and_then(|l| {
                let source = self.0.sources.get(l.source as usize)?;
                source.get(l.start as usize..l.end as usize)
            })
            .unwrap_or("")
    }

    /// The index of the line named `id`.
    fn index_of(&self, id: u32) -> Option<usize> {
        self.0.lines.binary_search_by_key(&id, |l| l.id).ok()
    }

    /// Where line `i` of `old` is in this document: the line with its key,
    /// saying the same.
    fn find(&self, old: &Self, i: usize) -> Option<usize> {
        let key = old.0.lines.get(i)?.key;
        let same = |at: &usize| self.0.lines[*at].key == key && self.line(*at) == old.line(i);
        Some(i)
            .filter(|&at| at < self.len())
            .filter(same)
            .or_else(|| (0..self.len()).find(same))
    }
}

impl PartialEq for SelectionDocument {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for SelectionDocument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SelectionDocument({} lines)", self.len())
    }
}

/// A document's lines as a selection's texts, one under the other.
pub(super) struct Lines<'a>(&'a SelectionDocument);

impl SelectionTexts for Lines<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn content(&self, i: usize) -> &str {
        self.0.line(i)
    }

    // Where a line is does not matter to what the document's selection is
    // asked: points and rows are the mounted texts'.
    fn frame(&self, i: usize) -> Bounds<Points> {
        Bounds::new(
            point(Points::ZERO, Points(i as f32)),
            size(Points(1.0), Points(1.0)),
        )
    }

    fn offset_at(&self, _: usize, _: Point<Points>) -> u32 {
        0
    }
}

/// The selection in the whole document.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Whole {
    document: SelectionDocument,
    model: SelectionModel,
}

impl Whole {
    /// Nothing is selected.
    pub(super) fn is_empty(&self) -> bool {
        self.model.is_empty()
    }

    /// The document is now `document`: the ends stay on their lines, and a
    /// selection that lost one is cleared.
    fn follow(&mut self, document: &SelectionDocument) {
        if self.document == *document {
            return;
        }
        let find = |p: Option<TextPosition>| {
            let p = p?;
            let line = document.find(&self.document, p.text)?;
            Some(TextPosition::new(line, p.offset))
        };
        let model = &self.model;
        let ends = find(model.anchor).zip(find(model.focus));
        let unit = model
            .anchor_unit
            .and_then(|(a, b)| find(Some(a)).zip(find(Some(b))));
        let granularity = model.granularity;
        self.model = SelectionModel::default();
        if let Some((anchor, focus)) = ends {
            self.model.anchor = Some(anchor);
            self.model.focus = Some(focus);
            if unit.is_some() {
                self.model.granularity = granularity;
                self.model.anchor_unit = unit;
            }
        }
        self.document = document.clone();
    }

    /// The selected text: the lines between the ends, a line break between
    /// two.
    fn text(&self) -> String {
        let Some((start, end)) = self.model.bounds() else {
            return String::new();
        };
        let mut out = String::new();
        for i in start.text..=end.text {
            let line = self.document.line(i);
            let from = match i == start.text {
                true => byte_offset(line, start.offset),
                false => 0,
            };
            let to = match i == end.text {
                true => byte_offset(line, end.offset),
                false => line.len(),
            };
            if i > start.text {
                out.push('\n');
            }
            out.push_str(&line[from..to]);
        }
        out
    }

    /// Where the selection starts in the document's text, in UTF-16 units.
    fn start_offset(&self) -> u32 {
        self.model.bounds().map_or(0, |(start, _)| {
            (0..start.text)
                .map(|i| utf16_len(self.document.line(i)) + 1)
                .sum::<u32>()
                + start.offset
        })
    }
}

/// A mounted text and the part of the document it shows: characters
/// `start..end` (UTF-16) of line `line`. A line drawn as several texts
/// (soft wrap) has one per part.
struct Place {
    text: usize,
    line: usize,
    start: u32,
    end: u32,
}

/// What the mounted `texts` show of `document`, in order.
fn places(texts: &impl SelectionTexts, document: &SelectionDocument) -> Vec<Place> {
    let mut out: Vec<Place> = Vec::with_capacity(texts.len());
    for text in 0..texts.len() {
        let Some(line) = texts
            .document_line(text)
            .and_then(|id| document.index_of(id))
        else {
            continue;
        };
        let start = match out.last() {
            Some(before) if before.line == line => before.end,
            _ => 0,
        };
        out.push(Place {
            text,
            line,
            start,
            end: start + utf16_len(texts.content(text)),
        });
    }
    out
}

/// Position `at` of the mounted texts in the document.
fn in_document(places: &[Place], at: TextPosition) -> Option<TextPosition> {
    let place = places.iter().find(|p| p.text == at.text)?;
    Some(TextPosition::new(place.line, place.start + at.offset))
}

/// Position `at` of the document in the mounted texts, and whether one
/// shows it: where none does, the nearest one's edge toward it.
fn on_screen(places: &[Place], at: TextPosition) -> Option<(TextPosition, bool)> {
    let next = places.partition_point(|p| (p.line, p.end) < (at.text, at.offset));
    match places.get(next) {
        Some(p) if p.line == at.text => Some((
            TextPosition::new(p.text, at.offset.saturating_sub(p.start)),
            true,
        )),
        Some(p) => Some((TextPosition::new(p.text, 0), false)),
        None => {
            let last = places.last()?;
            Some((TextPosition::new(last.text, last.end - last.start), false))
        }
    }
}

impl SelectionModel {
    /// Changes the selection in the area's whole document by `change`, and
    /// puts the model's ends where it meets the mounted texts. `focus` is
    /// the mounted position the focus goes to, when one is known.
    pub(super) fn change_document<T: SelectionTexts>(
        &mut self,
        texts: &T,
        document: &SelectionDocument,
        focus: Option<TextPosition>,
        change: impl FnOnce(&mut SelectionModel, &Lines<'_>),
    ) -> bool {
        let mut whole = self.whole.take().unwrap_or_else(|| {
            Box::new(Whole {
                document: document.clone(),
                model: SelectionModel::default(),
            })
        });
        let before = (whole.model.bounds(), self.bounds());
        whole.follow(document);
        change(&mut whole.model, &Lines(&whole.document));
        let after = whole.model.bounds();
        if whole.model.anchor.is_none() {
            // Without the keys a run kept: nothing is left to extend.
            *self = Self::default();
        } else {
            if focus.is_some() {
                self.focus = focus;
            }
            self.project(texts, &whole);
            self.whole = Some(whole);
        }
        (after, self.bounds()) != before
    }

    /// Puts the model's ends where `whole`'s selection meets the mounted
    /// `texts`: at the ends' own texts, or at the edge of what is mounted.
    fn project(&mut self, texts: &impl SelectionTexts, whole: &Whole) {
        let places = places(texts, &whole.document);
        let put = |end: Option<TextPosition>, at: Option<TextPosition>| {
            let at = at?;
            // The end of a wrapped part is the start of the next: an end
            // stays at the one it is at.
            end.filter(|&end| in_document(&places, end) == Some(at))
                .filter(|end| end.offset <= utf16_len(texts.content(end.text)))
                .or_else(|| Some(on_screen(&places, at)?.0))
        };
        self.anchor = put(self.anchor, whole.model.anchor);
        self.focus = put(self.focus, whole.model.focus);
        self.granularity = Unit::Character;
        self.anchor_unit = None;
        self.remember(texts);
    }

    /// Mounted position `at` in `document`. A text that shows none of its
    /// lines (the filler beside a line the other side lacks) counts as the
    /// end of the line above it, or the start of the first one below.
    pub(super) fn document_position(
        texts: &impl SelectionTexts,
        document: &SelectionDocument,
        at: TextPosition,
    ) -> Option<TextPosition> {
        let places = places(texts, document);
        in_document(&places, at).or_else(|| {
            let next = places.partition_point(|p| p.text < at.text);
            match next.checked_sub(1).and_then(|i| places.get(i)) {
                Some(above) => Some(TextPosition::new(above.line, above.end)),
                None => places.get(next).map(|p| TextPosition::new(p.line, p.start)),
            }
        })
    }

    /// [`SelectionModel::extend`] in a document.
    pub(super) fn extend_document<T: SelectionTexts>(
        &mut self,
        texts: &T,
        document: &SelectionDocument,
        movement: Movement,
        direction: Direction,
    ) -> bool {
        if self.whole.is_none() {
            return false;
        }
        if !matches!(movement, Movement::Line | Movement::LineEdge) {
            self.forget_keys();
            return self.change_document(texts, document, None, |model, lines| {
                model.extend(lines, movement, direction);
            });
        }
        // By a line: where the mounted texts are, while they show the focus.
        let turned = self.change_document(texts, document, None, |model, _| {
            if let Some((anchor, focus)) = model.directed(direction) {
                model.anchor = Some(anchor);
                model.focus = Some(focus);
                model.granularity = Unit::Character;
                model.anchor_unit = None;
            }
        });
        let Some(at) = self.whole.as_ref().and_then(|w| w.model.focus) else {
            return turned;
        };
        let forward = direction == Direction::Forward;
        let places = places(texts, document);
        let mounted = self
            .focus
            .filter(|&focus| in_document(&places, focus) == Some(at))
            .map(|focus| self.line_move(texts, focus, movement, forward));
        // The last line mounted is rarely the document's last: the line
        // past it is as far along as the focus is.
        let edge = document_edge(texts, forward);
        let to = mounted
            .filter(|(to, ..)| movement == Movement::LineEdge || *to != edge)
            .and_then(|(to, goal_x, upstream)| {
                Some((in_document(&places, to)?, Some(to), goal_x, upstream))
            });
        let (to, focus, goal_x, upstream) = to.unwrap_or_else(|| {
            let lines = Lines(document);
            let to = match (movement, forward) {
                (Movement::LineEdge, true) => TextPosition::new(at.text, u32::MAX),
                (Movement::LineEdge, false) => TextPosition::new(at.text, 0),
                (_, true) if at.text + 1 < lines.len() => TextPosition::new(at.text + 1, at.offset),
                (_, false) if at.text > 0 => TextPosition::new(at.text - 1, at.offset),
                _ => document_edge(&lines, forward),
            };
            (clamp_position(&lines, to), None, self.goal_x, false)
        });
        self.goal_x = goal_x;
        self.upstream = upstream;
        self.change_document(texts, document, focus, |model, _| model.focus = Some(to)) || turned
    }

    /// The whole document's selection, following the document `texts` have
    /// now, when the selection is in one.
    fn whole_now(&self, texts: &impl SelectionTexts) -> Option<Whole> {
        let mut whole = self.whole.as_deref()?.clone();
        if let Some(document) = texts.document() {
            whole.follow(&document);
        }
        Some(whole)
    }

    /// The selected text, when the selection is in a document.
    pub(super) fn document_text(&self, texts: &impl SelectionTexts) -> Option<String> {
        Some(self.whole_now(texts)?.text())
    }

    /// Where the selection starts in the document's text, when it is in one.
    pub(super) fn document_start(&self, texts: &impl SelectionTexts) -> Option<u32> {
        Some(self.whole_now(texts)?.start_offset())
    }

    /// Whether the mounted `texts` show all that is selected.
    pub(super) fn shows_all(&self, texts: &impl SelectionTexts) -> bool {
        let Some(whole) = self.whole_now(texts) else {
            return true;
        };
        let places = places(texts, &whole.document);
        let shown = |at| on_screen(&places, at).is_some_and(|(_, shown)| shown);
        whole
            .model
            .bounds()
            .is_some_and(|(start, end)| shown(start) && shown(end))
    }
}

#[cfg(test)]
mod tests;
