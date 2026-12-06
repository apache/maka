//! Decorations: how a plugin asks the view to draw a range (attributes on
//! inline content or on a node) or a widget at a position, without
//! changing the document. They map through changes as the selection does.

use std::{collections::BTreeMap, sync::Arc};

use serde_json::Value;

use crate::rich_editor::{model::Node, transform::Mappable};

/// What a [`Decoration`] draws.
#[derive(Debug, Clone, PartialEq)]
pub enum DecorationKind {
    /// Attributes (classes, styles) on the inline content of the range.
    Inline {
        /// The attributes.
        attrs: BTreeMap<String, Value>,
        /// Whether content inserted at the start joins the range.
        inclusive_start: bool,
        /// Whether content inserted at the end joins the range.
        inclusive_end: bool,
    },
    /// Draw one source character as another, or hide a run of text.
    Replacement(Option<char>),
    /// A widget the view makes for `key` at `from` (`to` equals `from`).
    Widget {
        /// What the view makes the widget from.
        key: String,
        /// Which side of the position it sticks to: negative before
        /// content inserted there, otherwise after.
        side: i32,
    },
    /// Attributes on the node that spans exactly the range.
    Node {
        /// The attributes.
        attrs: BTreeMap<String, Value>,
    },
}

/// One decoration over `from..to`.
#[derive(Debug, Clone, PartialEq)]
pub struct Decoration {
    /// The start.
    pub from: usize,
    /// The end.
    pub to: usize,
    /// What it draws.
    pub kind: DecorationKind,
    /// Free-form data for plugins (ProseMirror's `spec`): what they find
    /// decorations by.
    pub spec: BTreeMap<String, Value>,
}

impl Decoration {
    /// Attributes on the inline content of `from..to`.
    pub fn inline(from: usize, to: usize, attrs: BTreeMap<String, Value>) -> Self {
        Self {
            from,
            to,
            kind: DecorationKind::Inline {
                attrs,
                inclusive_start: false,
                inclusive_end: false,
            },
            spec: BTreeMap::new(),
        }
    }

    /// Omit inline text over `from..to` while retaining its document positions.
    ///
    /// Like [`Decoration::inline`], a range spanning multiple textblocks is
    /// clipped to each textblock's inline content independently. Within each
    /// textblock, endpoints must lie on UTF-16 character boundaries inside text
    /// nodes; ranges with `from >= to` are dropped by `DecorationSet`, and a
    /// clipped span with an endpoint inside a surrogate pair is ignored for that
    /// textblock. Mapping follows non-inclusive range semantics: partial edits
    /// shrink or grow the range and a single-step replacement of the whole span
    /// keeps the new text concealed, while deleting the span drops the
    /// decoration.
    pub fn conceal(from: usize, to: usize) -> Self {
        Self {
            from,
            to,
            kind: DecorationKind::Replacement(None),
            spec: BTreeMap::new(),
        }
    }

    /// Draw the single BMP character (one UTF-16 code unit) at `from` as `glyph`.
    ///
    /// If `from` points into a multi-unit UTF-16 surrogate pair, rendering
    /// leaves the source character untouched so surrogate boundaries stay
    /// intact. Deleting or replacing the character drops the decoration.
    pub fn replace_char(from: usize, glyph: char) -> Self {
        Self {
            from,
            to: from.saturating_add(1),
            kind: DecorationKind::Replacement(Some(glyph)),
            spec: BTreeMap::new(),
        }
    }

    fn is_valid(&self) -> bool {
        match &self.kind {
            DecorationKind::Replacement(None) => self.from < self.to,
            DecorationKind::Replacement(Some(_)) => self.to.checked_sub(self.from) == Some(1),
            _ => true,
        }
    }

    /// A widget at `pos`.
    pub fn widget(pos: usize, key: &str, side: i32) -> Self {
        Self {
            from: pos,
            to: pos,
            kind: DecorationKind::Widget {
                key: key.to_owned(),
                side,
            },
            spec: BTreeMap::new(),
        }
    }

    /// Attributes on the node at `from..to`.
    pub fn node(from: usize, to: usize, attrs: BTreeMap<String, Value>) -> Self {
        Self {
            from,
            to,
            kind: DecorationKind::Node { attrs },
            spec: BTreeMap::new(),
        }
    }

    /// The same with `spec`.
    pub fn with_spec(mut self, spec: BTreeMap<String, Value>) -> Self {
        self.spec = spec;
        self
    }

    /// Whether content inserted at its edges joins it (inline ones).
    pub fn inclusive(mut self, start: bool, end: bool) -> Self {
        if let DecorationKind::Inline {
            inclusive_start,
            inclusive_end,
            ..
        } = &mut self.kind
        {
            *inclusive_start = start;
            *inclusive_end = end;
        }
        self
    }

    /// It after the change `mapping` describes; `None` when the change
    /// removed what it decorates.
    pub fn map(&self, mapping: &dyn Mappable) -> Option<Decoration> {
        let (from, to) = self.mapped_range(mapping)?;
        Some(Decoration {
            from,
            to,
            kind: self.kind.clone(),
            spec: self.spec.clone(),
        })
    }

    /// Where it lies after the change `mapping` describes; `None` when
    /// the change removed what it decorates.
    fn mapped_range(&self, mapping: &dyn Mappable) -> Option<(usize, usize)> {
        match &self.kind {
            DecorationKind::Inline {
                inclusive_start,
                inclusive_end,
                ..
            } => {
                let from = mapping.map(self.from, if *inclusive_start { -1 } else { 1 });
                let to = mapping.map(self.to, if *inclusive_end { 1 } else { -1 });
                (from < to).then_some((from, to))
            }
            DecorationKind::Replacement(Some(_)) => {
                if self.to.checked_sub(self.from) != Some(1) {
                    return None;
                }
                let from = mapping.map_result(self.from, 1);
                let to = mapping.map_result(self.to, -1);
                (!from.deleted && !to.deleted && to.pos.checked_sub(from.pos) == Some(1))
                    .then_some((from.pos, to.pos))
            }
            DecorationKind::Replacement(None) => {
                if self.from >= self.to {
                    return None;
                }
                let from = mapping.map(self.from, 1);
                let to = mapping.map(self.to, -1);
                (from < to).then_some((from, to))
            }
            DecorationKind::Widget { side, .. } => {
                let result = mapping.map_result(self.from, if *side < 0 { -1 } else { 1 });
                (!result.deleted).then_some((result.pos, result.pos))
            }
            DecorationKind::Node { .. } => {
                let from = mapping.map_result(self.from, 1);
                let to = mapping.map_result(self.to, -1);
                (!from.deleted && !to.deleted && from.pos < to.pos).then_some((from.pos, to.pos))
            }
        }
    }
}

/// A plugin's decorations, sorted by start and end.
///
/// Cloning shares the list, so a plugin that keeps its set in its state
/// and hands out clones of it gives the view the same set until it makes
/// a new one; the view then compares the two by identity, not item by
/// item.
#[derive(Debug, Clone, Default)]
pub struct DecorationSet {
    decorations: Arc<Vec<Decoration>>,
}

impl PartialEq for DecorationSet {
    fn eq(&self, other: &Self) -> bool {
        self.ptr_eq(other) || self.decorations == other.decorations
    }
}

impl DecorationSet {
    /// No decorations.
    pub fn empty() -> Self {
        Self::default()
    }

    /// A set of `decorations` over `doc` (dropping those outside it).
    pub fn create(doc: &Node, decorations: Vec<Decoration>) -> Self {
        let size = doc.content().size();
        let mut decorations: Vec<_> = decorations
            .into_iter()
            .filter(|decoration| decoration.is_valid() && decoration.to <= size)
            .collect();
        sort(&mut decorations);
        Self {
            decorations: Arc::new(decorations),
        }
    }

    /// Whether `other` is this set (a clone of it), not only equal.
    pub(crate) fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.decorations, &other.decorations)
    }

    /// Whether it has none.
    pub fn is_empty(&self) -> bool {
        self.decorations.is_empty()
    }

    /// Its decorations, in order.
    pub fn iter(&self) -> impl Iterator<Item = &Decoration> {
        self.decorations.iter()
    }

    /// The decorations touching `from..=to` (all when both are `None`).
    pub fn find(&self, from: Option<usize>, to: Option<usize>) -> Vec<&Decoration> {
        let from = from.unwrap_or(0);
        let to = to.unwrap_or(usize::MAX);
        self.decorations
            .iter()
            .take_while(|decoration| decoration.from <= to)
            .filter(|decoration| decoration.to >= from)
            .collect()
    }

    /// The decorations touching `from..=to` whose spec passes `predicate`.
    pub fn find_by(
        &self,
        from: Option<usize>,
        to: Option<usize>,
        predicate: impl Fn(&BTreeMap<String, Value>) -> bool,
    ) -> Vec<&Decoration> {
        self.find(from, to)
            .into_iter()
            .filter(|decoration| predicate(&decoration.spec))
            .collect()
    }

    /// The set after the change `mapping` describes, over `doc` (the
    /// changed document). When the change moves none of them, the same
    /// set (a clone sharing it).
    pub fn map(&self, mapping: &dyn Mappable, doc: &Node) -> Self {
        let size = doc.content().size();
        let unmoved = self.decorations.iter().all(|decoration| {
            decoration.to <= size
                && decoration.mapped_range(mapping) == Some((decoration.from, decoration.to))
        });
        if unmoved {
            return self.clone();
        }
        let mut decorations: Vec<_> = self
            .decorations
            .iter()
            .filter_map(|decoration| decoration.map(mapping))
            .filter(|decoration| decoration.to <= size)
            .collect();
        sort(&mut decorations);
        Self {
            decorations: Arc::new(decorations),
        }
    }

    /// The set with `decorations` added.
    pub fn add(&self, decorations: Vec<Decoration>) -> Self {
        let mut all = Vec::clone(&self.decorations);
        all.extend(decorations.into_iter().filter(Decoration::is_valid));
        sort(&mut all);
        Self {
            decorations: Arc::new(all),
        }
    }

    /// The set without `decorations`.
    pub fn remove(&self, decorations: &[Decoration]) -> Self {
        Self {
            decorations: Arc::new(
                self.decorations
                    .iter()
                    .filter(|decoration| !decorations.contains(decoration))
                    .cloned()
                    .collect(),
            ),
        }
    }
}

fn sort(decorations: &mut [Decoration]) {
    crate::sort::sort_by_key(decorations, |decoration| (decoration.from, decoration.to));
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::rich_editor::state::test_util::*;

    fn class(name: &str) -> BTreeMap<String, Value> {
        [("class".to_owned(), json!(name))].into_iter().collect()
    }

    #[test]
    fn a_set_maps_to_itself_when_nothing_moves_and_anew_when_something_does() {
        let s = schema();
        let state = state(&s, doc(&s, vec![p(&s, "one"), p(&s, "two")]), vec![]);
        // "one" is 1..4; "two" is 6..9.
        let set = DecorationSet::create(
            state.doc(),
            vec![
                Decoration::inline(1, 4, class("a")),
                Decoration::inline(6, 9, class("b")),
            ],
        );
        assert!(set.ptr_eq(&set.clone()));

        let mut tr = state.tr();
        tr.insert_text("!", Some(9), Some(9));
        let after = set.map(&tr.mapping, tr.doc());
        assert!(
            after.ptr_eq(&set),
            "typing at the end of the last one moves none"
        );

        let mut tr = state.tr();
        tr.insert_text("!", Some(4), Some(4));
        let after = set.map(&tr.mapping, tr.doc());
        assert!(!after.ptr_eq(&set));
        let ranges: Vec<_> = after.iter().map(|d| (d.from, d.to)).collect();
        assert_eq!(ranges, [(1, 4), (7, 10)]);
        assert_ne!(after, set);
        assert_eq!(
            after,
            DecorationSet::create(tr.doc(), after.iter().cloned().collect())
        );
    }

    #[test]
    fn replacement_decorations_map_and_drop_across_edits() {
        let s = schema();
        // Paragraph content "- **hi**" lies at positions 1..9.
        let state = state(&s, doc(&s, vec![p(&s, "- **hi**")]), vec![]);
        let bullet = Decoration::replace_char(1, '•');
        let open = Decoration::conceal(3, 5);
        let close = Decoration::conceal(7, 9);
        let set = DecorationSet::create(state.doc(), vec![bullet, open, close]);

        // Typing at the end moves none of the decorations (shares the Arc).
        let mut tr = state.tr();
        tr.insert_text("!", Some(9), Some(9));
        let after = set.map(&tr.mapping, tr.doc());
        assert!(after.ptr_eq(&set));

        // Typing before them shifts all three by 2.
        let mut tr = state.tr();
        tr.insert_text("ab", Some(1), Some(1));
        let after = set.map(&tr.mapping, tr.doc());
        let spans: Vec<_> = after
            .iter()
            .map(|d| (d.from, d.to, d.kind.clone()))
            .collect();
        assert_eq!(
            spans,
            [
                (3, 4, DecorationKind::Replacement(Some('•'))),
                (5, 7, DecorationKind::Replacement(None)),
                (9, 11, DecorationKind::Replacement(None)),
            ]
        );

        // Inserting inside a conceal range widens it without dropping it.
        let mut tr = state.tr();
        tr.insert_text("*", Some(4), Some(4));
        let after = set.map(&tr.mapping, tr.doc());
        let spans: Vec<_> = after.iter().map(|d| (d.from, d.to)).collect();
        assert_eq!(spans, [(1, 2), (3, 6), (8, 10)]);

        // Deleting or replacing the single character drops replace_char.
        let mut tr = state.tr();
        tr.delete(1, 2).unwrap();
        let after = set.map(&tr.mapping, tr.doc());
        assert_eq!(after.iter().count(), 2);

        let mut tr = state.tr();
        tr.insert_text("+", Some(1), Some(2));
        let after = set.map(&tr.mapping, tr.doc());
        assert_eq!(after.iter().count(), 2);

        // Deleting a full conceal range drops it.
        let mut tr = state.tr();
        tr.delete(3, 5).unwrap();
        let after = set.map(&tr.mapping, tr.doc());
        let spans: Vec<_> = after.iter().map(|d| (d.from, d.to)).collect();
        assert_eq!(spans, [(1, 2), (5, 7)]);

        // Invalid replacements (empty, inverted, overflow, multi-unit replace_char)
        // are rejected consistently by create and add, preserving ptr_eq on no-op map.
        let bad = vec![
            Decoration::conceal(3, 3),
            Decoration::conceal(5, 3),
            Decoration::replace_char(usize::MAX, 'x'),
            Decoration {
                from: 1,
                to: 3,
                kind: DecorationKind::Replacement(Some('•')),
                spec: BTreeMap::new(),
            },
        ];
        let created = DecorationSet::create(state.doc(), bad.clone());
        assert!(created.is_empty());
        let added = DecorationSet::empty().add(bad);
        assert!(added.is_empty());
    }
}
