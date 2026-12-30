//! Decorations: how a plugin asks the view to draw a range (attributes on
//! inline content or on a node) or a view at a position, without
//! changing the document. They map through changes as the selection does.

use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, OnceLock},
};

use nsh_core::prelude::{AnyElement, IntoElement};
use serde_json::Value;

use crate::rich_editor::{model::Node, transform::Mappable, view::DecorationViewCx};

/// What renders a view decoration ([`Decoration::view`]).
#[derive(Clone)]
pub struct DecorationView(Arc<dyn Fn(&DecorationViewCx) -> AnyElement + Send + Sync>);

impl DecorationView {
    pub(crate) fn render(&self, cx: &DecorationViewCx) -> AnyElement {
        (self.0)(cx)
    }
}

impl fmt::Debug for DecorationView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DecorationView")
    }
}

/// Equal when they are the same function (a clone of it).
impl PartialEq for DecorationView {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// What a [`Decoration`] draws.
#[derive(Debug, Clone, PartialEq)]
pub enum DecorationKind {
    /// Attributes (`class`, and `style` as CSS declarations) on the inline
    /// content of the range.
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
    /// A view drawn in the text at `from` (`to` equals `from`).
    View {
        /// What renders it.
        view: DecorationView,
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
#[derive(Debug, Clone)]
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

/// Two views with the same `key` in their `spec` are the same view, whatever
/// function renders them (ProseMirror's rule).
impl PartialEq for Decoration {
    fn eq(&self, other: &Self) -> bool {
        if (self.from, self.to) != (other.from, other.to) {
            return false;
        }
        if let (DecorationKind::View { side: a, .. }, DecorationKind::View { side: b, .. }) =
            (&self.kind, &other.kind)
            && self.key().is_some()
            && self.key() == other.key()
        {
            return a == b;
        }
        self.kind == other.kind && self.spec == other.spec
    }
}

impl Decoration {
    /// The `key` of its `spec`, a string or a number: which view it is
    /// across redraws.
    pub(crate) fn key(&self) -> Option<&Value> {
        self.spec
            .get("key")
            .filter(|key| key.is_string() || key.is_number())
    }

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

    /// The view `render` makes, drawn in the text at `pos`.
    ///
    /// `pos` is inside a textblock: between two blocks nothing is drawn.
    /// Deleting the character on the view's side (before it when `side` is
    /// negative, after it otherwise) drops the decoration.
    ///
    /// The view is kept while the decoration is the same: the same `render`
    /// (a clone of the decoration, mapped or not), or the same `key` in its
    /// [`spec`](Decoration::with_spec). A key names one view in the whole
    /// editor, whichever plugin draws it, and keeps the `class` of its box
    /// too.
    pub fn view<E: IntoElement>(
        pos: usize,
        side: i32,
        render: impl Fn(&DecorationViewCx) -> E + Send + Sync + 'static,
    ) -> Self {
        Self {
            from: pos,
            to: pos,
            kind: DecorationKind::View {
                view: DecorationView(Arc::new(move |cx| render(cx).into_element())),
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
        Some(self.with_range(self.mapped_range(mapping)?))
    }

    fn with_range(&self, (from, to): (usize, usize)) -> Self {
        Self {
            from,
            to,
            kind: self.kind.clone(),
            spec: self.spec.clone(),
        }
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
            DecorationKind::View { side, .. } => {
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

const INDEX_THRESHOLD: usize = 32;
const INDEX_BLOCK: usize = 8;
const REMOVE_SCAN_THRESHOLD: usize = 8;

#[derive(Default)]
struct Inner {
    decorations: Vec<Decoration>,
    /// Lazily built static midpoint max-segment-tree over `INDEX_BLOCK`-sized
    /// chunks of `decorations`, initialized on the first non-prefix range
    /// query with `end > INDEX_THRESHOLD`.
    max_to: OnceLock<Vec<usize>>,
}

impl Inner {
    fn max_to(&self) -> &[usize] {
        self.max_to.get_or_init(|| {
            let blocks = self.decorations.len().div_ceil(INDEX_BLOCK);
            let mut tree = vec![0; blocks * 2 - 1];
            build_max_to(&self.decorations, &mut tree, 0, (0, blocks));
            tree
        })
    }

    fn collect<'a>(
        &'a self,
        max_to: &[usize],
        node: usize,
        (lo, hi): (usize, usize),
        (from, end): (usize, usize),
        visit: &mut impl FnMut(&'a Decoration),
    ) {
        if lo * INDEX_BLOCK >= end || max_to[node] < from {
            return;
        }
        if hi - lo == 1 {
            let start = lo * INDEX_BLOCK;
            for d in &self.decorations[start..(start + INDEX_BLOCK).min(end)] {
                if d.to >= from {
                    visit(d);
                }
            }
            return;
        }
        let mid = lo + (hi - lo) / 2;
        self.collect(max_to, node + 1, (lo, mid), (from, end), visit);
        self.collect(max_to, node + 2 * (mid - lo), (mid, hi), (from, end), visit);
    }
}

/// A plugin's decorations, sorted by start and end.
///
/// Cloning shares the list, so a plugin that keeps its set in its state
/// and hands out clones of it gives the view the same set until it makes
/// a new one; the view then compares the two by identity, not item by
/// item.
#[derive(Clone, Default)]
pub struct DecorationSet {
    inner: Arc<Inner>,
}

impl fmt::Debug for DecorationSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DecorationSet")
            .field("decorations", &self.inner.decorations)
            .finish()
    }
}

impl PartialEq for DecorationSet {
    fn eq(&self, other: &Self) -> bool {
        self.ptr_eq(other) || self.inner.decorations == other.inner.decorations
    }
}

impl DecorationSet {
    /// No decorations.
    pub fn empty() -> Self {
        Self::default()
    }

    fn detach(&self) -> Self {
        Self::from_sorted(self.inner.decorations.clone())
    }

    fn from_sorted(decorations: Vec<Decoration>) -> Self {
        Self {
            inner: Arc::new(Inner {
                decorations,
                max_to: OnceLock::new(),
            }),
        }
    }

    /// A set of `decorations` over `doc` (dropping those outside it).
    pub fn create(doc: &Node, decorations: Vec<Decoration>) -> Self {
        let size = doc.content().size();
        let mut decorations: Vec<_> = decorations
            .into_iter()
            .filter(|decoration| decoration.is_valid() && decoration.to <= size)
            .collect();
        sort(&mut decorations);
        Self::from_sorted(decorations)
    }

    /// Whether `other` is this set (a clone of it), not only equal.
    pub(crate) fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// Whether it has none.
    pub fn is_empty(&self) -> bool {
        self.inner.decorations.is_empty()
    }

    /// Its decorations, in order.
    pub fn iter(&self) -> impl Iterator<Item = &Decoration> {
        self.inner.decorations.iter()
    }

    /// The decorations touching `from..=to` (all when both are `None`).
    pub fn find(&self, from: Option<usize>, to: Option<usize>) -> Vec<&Decoration> {
        self.find_by(from, to, |_| true)
    }

    /// The decorations touching `from..=to` whose spec passes `predicate`.
    pub fn find_by(
        &self,
        from: Option<usize>,
        to: Option<usize>,
        predicate: impl Fn(&BTreeMap<String, Value>) -> bool,
    ) -> Vec<&Decoration> {
        let from = from.unwrap_or(0);
        let to = to.unwrap_or(usize::MAX);
        let decorations = &self.inner.decorations;
        let end = if to == usize::MAX {
            decorations.len()
        } else {
            decorations.partition_point(|d| d.from <= to)
        };
        if end == 0 {
            return Vec::new();
        }
        if from == 0 || end <= INDEX_THRESHOLD {
            return decorations[..end]
                .iter()
                .filter(|d| d.to >= from && predicate(&d.spec))
                .collect();
        }
        let mut out = Vec::new();
        let max_to = self.inner.max_to();
        let blocks = decorations.len().div_ceil(INDEX_BLOCK);
        self.inner
            .collect(max_to, 0, (0, blocks), (from, end), &mut |d| {
                if predicate(&d.spec) {
                    out.push(d);
                }
            });
        out
    }

    /// The set after the change `mapping` describes, over `doc` (the
    /// changed document). When the change moves none of them, the same
    /// set (a clone sharing it).
    pub fn map(&self, mapping: &dyn Mappable, doc: &Node) -> Self {
        let size = doc.content().size();
        for (i, d) in self.inner.decorations.iter().enumerate() {
            let range = d.mapped_range(mapping);
            if d.to <= size && range == Some(key(d)) {
                continue;
            }
            return self.map_from(i, range, mapping, size);
        }
        self.clone()
    }

    #[inline(never)]
    fn map_from(
        &self,
        i: usize,
        first_range: Option<(usize, usize)>,
        mapping: &dyn Mappable,
        size: usize,
    ) -> Self {
        let src = &self.inner.decorations;
        let mut decorations = Vec::with_capacity(src.len());
        decorations.extend_from_slice(&src[..i]);
        let mut sorted = true;
        let mut push = |d: &Decoration, range| {
            sorted &= decorations.last().is_none_or(|last| key(last) <= range);
            decorations.push(d.with_range(range));
        };
        if let Some(range) = first_range.filter(|&(_, to)| to <= size) {
            push(&src[i], range);
        }
        for d in &src[i + 1..] {
            if let Some(range) = d.mapped_range(mapping).filter(|&(_, to)| to <= size) {
                push(d, range);
            }
        }
        if !sorted {
            crate::sort::sort_by_key(&mut decorations, key);
        }
        Self::from_sorted(decorations)
    }

    /// The set with `decorations` added.
    pub fn add(&self, decorations: Vec<Decoration>) -> Self {
        let mut added: Vec<_> = decorations
            .into_iter()
            .filter(Decoration::is_valid)
            .collect();
        if added.is_empty() {
            return self.detach();
        }
        sort(&mut added);
        let existing = &self.inner.decorations;
        if existing.is_empty() {
            return Self::from_sorted(added);
        }
        let mut merged = Vec::with_capacity(existing.len() + added.len());
        let mut ei = 0;
        for d in added {
            while ei < existing.len() && key(&existing[ei]) <= key(&d) {
                merged.push(existing[ei].clone());
                ei += 1;
            }
            merged.push(d);
        }
        merged.extend_from_slice(&existing[ei..]);
        Self::from_sorted(merged)
    }

    /// The set without `decorations`.
    pub fn remove(&self, decorations: &[Decoration]) -> Self {
        let src = &self.inner.decorations;
        if src.is_empty() || decorations.is_empty() {
            return self.detach();
        }
        if decorations.len() <= REMOVE_SCAN_THRESHOLD {
            let remaining = src.iter().filter(|d| !decorations.contains(d));
            return Self::from_sorted(remaining.cloned().collect());
        }
        let mut targets: Vec<&Decoration> = decorations.iter().collect();
        if !targets.is_sorted_by_key(|d| key(d)) {
            crate::sort::sort_by_key(&mut targets, |d| key(d));
        }
        targets.dedup();
        let mut ti = 0;
        let remaining = src.iter().filter(|d| {
            let k = key(d);
            if ti < targets.len() && key(targets[ti]) < k {
                ti += targets[ti..].partition_point(|t| key(t) < k);
            }
            !targets[ti..]
                .iter()
                .take_while(|t| key(t) == k)
                .any(|&t| t == *d)
        });
        Self::from_sorted(remaining.cloned().collect())
    }
}

fn key(decoration: &Decoration) -> (usize, usize) {
    (decoration.from, decoration.to)
}

fn sort(decorations: &mut [Decoration]) {
    if !decorations.is_sorted_by_key(key) {
        crate::sort::sort_by_key(decorations, key);
    }
}

fn build_max_to(
    decos: &[Decoration],
    out: &mut [usize],
    node: usize,
    (lo, hi): (usize, usize),
) -> usize {
    let max = if hi - lo == 1 {
        let start = lo * INDEX_BLOCK;
        decos[start..(start + INDEX_BLOCK).min(decos.len())]
            .iter()
            .map(|d| d.to)
            .max()
            .unwrap_or(0)
    } else {
        let mid = lo + (hi - lo) / 2;
        let left = build_max_to(decos, out, node + 1, (lo, mid));
        let right = build_max_to(decos, out, node + 2 * (mid - lo), (mid, hi));
        left.max(right)
    };
    out[node] = max;
    max
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::rich_editor::state::test_util::*;

    fn class(name: &str) -> BTreeMap<String, Value> {
        [("class".to_owned(), json!(name))].into_iter().collect()
    }

    fn empty(_: &DecorationViewCx) -> impl IntoElement + use<> {
        nsh_core::prelude::view()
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

    fn tag(from: usize, to: usize, id: usize) -> Decoration {
        let spec = [("id".to_owned(), json!(id))].into_iter().collect();
        Decoration::inline(from, to, class("c")).with_spec(spec)
    }

    fn ids<'a>(it: impl IntoIterator<Item = &'a Decoration>) -> Vec<u64> {
        it.into_iter()
            .map(|d| d.spec["id"].as_u64().unwrap())
            .collect()
    }

    fn check_queries(set: &DecorationSet, ranges: &[(usize, usize)]) {
        let mut qs = vec![
            (None, None),
            (Some(0), Some(usize::MAX)),
            (Some(usize::MAX), Some(usize::MAX)),
        ];
        qs.extend(ranges.iter().map(|&(a, b)| (Some(a), Some(b))));
        for (from, to) in qs {
            let (lo, hi) = (from.unwrap_or(0), to.unwrap_or(usize::MAX));
            let want: Vec<_> = set
                .iter()
                .take_while(|d| d.from <= hi)
                .filter(|d| d.to >= lo)
                .collect();
            assert_eq!(set.find(from, to), want);
        }
    }

    #[test]
    fn find_handles_inverted_zero_width_spanning_and_boundary_ranges() {
        let s = schema();
        let d = doc(&s, vec![p(&s, &"x".repeat(80))]);
        let sz = d.content().size();
        let mut core = vec![tag(0, sz, 0), Decoration::view(10, 1, empty)];
        core.extend([tag(15, 5, 2), tag(4, 12, 3)]);
        let small = DecorationSet::create(&d, core);
        let indexed = small.add((0..40).map(|i| tag(20 + i, 21 + i, 100 + i)).collect());
        for set in [&small, &indexed] {
            check_queries(set, &[(0, 0), (10, 10), (12, 6)]);
            check_queries(set, &[(5, 15), (sz, 0), (sz + 1, sz + 9)]);
            assert_eq!(set.find(Some(sz), Some(0)).len(), 1);
            let hit = set.find(Some(5), Some(15));
            assert!(hit.iter().any(|d| key(d) == (15, 5)));
        }
    }

    #[test]
    fn create_add_and_map_preserve_tie_order_and_handle_out_of_order_remap() {
        let s = schema();
        let st = state(&s, doc(&s, vec![p(&s, "abcdef")]), vec![]);
        let (a, b, c, d) = (tag(2, 5, 1), tag(2, 5, 2), tag(2, 5, 3), tag(2, 5, 4));
        let set = DecorationSet::create(st.doc(), vec![a.clone(), b.clone(), a]);
        let noop = set.add(vec![Decoration::conceal(3, 3)]);
        assert!(noop == set && !noop.ptr_eq(&set));
        let added = set.add(vec![c, Decoration::conceal(4, 2), d, b]);
        assert_eq!(ids(added.iter()), [1, 2, 1, 3, 4, 2]);

        let mut tr = st.tr();
        tr.insert_text("!", Some(1), Some(1));
        let shifted = added.map(&tr.mapping, tr.doc());
        assert_eq!(ids(shifted.iter()), [1, 2, 1, 3, 4, 2]);

        let w = Decoration::view(3, 1, empty).with_spec(tag(0, 0, 10).spec);
        let rev = DecorationSet::create(st.doc(), vec![w, tag(3, 5, 11).inclusive(true, false)]);
        let mut tr = st.tr();
        tr.insert_text("xy", Some(3), Some(3));
        let mapped = rev.map(&tr.mapping, tr.doc());
        assert_eq!(ids(mapped.iter()), [11, 10]);
        assert_eq!(mapped.iter().map(key).collect::<Vec<_>>(), [(3, 7), (5, 5)]);
    }

    #[test]
    fn remove_drops_all_equal_duplicates_across_scan_and_indexed_thresholds() {
        let (x1, x2) = (tag(4, 8, 1), tag(4, 8, 2));
        let x3 = Decoration::inline(4, 8, class("y")).with_spec(x1.spec.clone());
        let tail: Vec<_> = (0..16)
            .map(|i| tag(10 + i * 2, 12 + i * 2, 10 + i))
            .collect();
        let mut all = vec![x1.clone(), x2.clone(), x1.clone(), x3.clone()];
        all.extend(tail.clone());
        let set = DecorationSet::empty().add(all);
        assert!(set.remove(&[]) == set && !set.remove(&[]).ptr_eq(&set));

        let small = set.remove(std::slice::from_ref(&x1));
        assert!(!small.iter().any(|d| d == &x1));
        assert!(small.iter().any(|d| d == &x2) && small.iter().any(|d| d == &x3));

        let mut rm: Vec<_> = [9, 2, 9, 0, 5, 7, 11, 13, 15]
            .map(|i| tail[i].clone())
            .into();
        rm.extend([x1, tag(99, 100, 999)]);
        let want: Vec<_> = set.iter().filter(|d| !rm.contains(d)).cloned().collect();
        assert_eq!(set.remove(&rm), DecorationSet::empty().add(want));
    }

    #[test]
    fn find_by_invokes_predicate_only_on_matching_ranges_in_order() {
        for count in [10usize, 80] {
            let mut decos = vec![tag(0, 200, 999)];
            decos.extend((0..count).map(|i| tag(i * 2, i * 2 + 1, i)));
            let set = DecorationSet::empty().add(decos);
            let seen = std::cell::RefCell::new(Vec::new());
            let found = set.find_by(Some(14), Some(18), |spec| {
                let id = spec["id"].as_u64().unwrap();
                seen.borrow_mut().push(id);
                id % 2 == 0
            });
            let expected = ids(set.find(Some(14), Some(18)));
            assert_eq!(*seen.borrow(), expected);
            let even: Vec<_> = expected.into_iter().filter(|id| id % 2 == 0).collect();
            assert_eq!(ids(found), even);
        }
    }

    #[test]
    fn map_fast_path_fresh_arc_debug_and_partial_eq_match_baseline() {
        let s = schema();
        let st = state(&s, doc(&s, vec![p(&s, &"a".repeat(60))]), vec![]);
        let mut tr = st.tr();
        tr.insert_text("!", Some(61), Some(61));
        let empty = DecorationSet::empty();
        assert!(empty.map(&tr.mapping, tr.doc()).ptr_eq(&empty));

        let decos: Vec<_> = (0..45).map(|i| tag(1 + i, 2 + i, i)).collect();
        let set = DecorationSet::create(st.doc(), decos.clone());
        let other = DecorationSet::create(st.doc(), decos);
        assert!(set == other && !set.ptr_eq(&other) && set.map(&tr.mapping, tr.doc()).ptr_eq(&set));
        let items: Vec<_> = set.iter().collect();
        assert_eq!(
            format!("{set:?}"),
            format!("DecorationSet {{ decorations: {items:?} }}")
        );

        let mut shrink = st.tr();
        shrink.delete(40, 61).unwrap();
        let trimmed = set.map(&shrink.mapping, shrink.doc());
        assert!(!trimmed.ptr_eq(&set) && trimmed.iter().count() == 39);

        let mut clear = st.tr();
        clear.delete(1, 61).unwrap();
        let cleared = set.map(&clear.mapping, clear.doc());
        assert!(!cleared.ptr_eq(&set) && cleared.is_empty());
    }

    #[test]
    fn large_indexed_set_matches_linear_scan_across_query_shapes() {
        let mut decos = vec![tag(0, 20_000, 0), tag(5_000, 1_000, 1)];
        for i in 0..1_998usize {
            let p = (i * 10) % 19_500;
            decos.push(match i % 4 {
                0 => Decoration::view(p, if i % 8 == 0 { -1 } else { 1 }, empty),
                1 => Decoration::inline(p, p + 5 + (i % 40), class("s")),
                2 => Decoration::inline(p, p + 500, class("m")),
                _ => Decoration::node(p, p + 10, class("n")),
            });
        }
        let set = DecorationSet::empty().add(decos);
        check_queries(&set, &[(0, 5), (5_000, 5_000), (4_990, 5_010)]);
        check_queries(&set, &[(1_000, 15_000), (19_490, 20_000), (25_000, 26_000)]);
        check_queries(&set, &[(10_000, 500), (5_000, 4_000)]);
    }
}
