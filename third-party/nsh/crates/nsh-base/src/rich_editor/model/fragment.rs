//! Fragments: a node's children, immutable and shared.

use std::{fmt, sync::Arc};

use serde_json::Value;

use super::{Node, NodeVisitor, Schema, SchemaError};

/// A sequence of nodes, a node's content. Cheap to clone. Adjacent texts of
/// the same marks are always joined and empty texts dropped.
#[derive(Clone)]
pub struct Fragment {
    storage: Storage,
    size: usize,
}

/// The number of children from which a fragment keeps an offset index.
/// Below it, a linear scan over the children's sizes is as fast as a binary
/// search and the index would only cost memory; a large document's top
/// level (thousands of blocks) is where positions are resolved by search.
const INDEX_MIN_CHILDREN: usize = 32;

/// A fragment's children: shared as they are when few, with the end offset
/// of each child when many. The index is built once, when the fragment is
/// made (fragments are immutable), so reading it needs no synchronization
/// and a fragment stays `Send + Sync`.
#[derive(Clone)]
enum Storage {
    Small(Arc<[Node]>),
    Indexed(Arc<IndexedFragment>),
}

struct IndexedFragment {
    nodes: Box<[Node]>,
    /// `ends[i]`: the offset where child `i` ends, the sum of the sizes of
    /// children `0..=i`. Ascending (non-strictly), the last equal to the
    /// fragment's size.
    ends: Box<[usize]>,
}

impl Storage {
    fn nodes(&self) -> &[Node] {
        match self {
            Self::Small(nodes) => nodes,
            Self::Indexed(indexed) => &indexed.nodes,
        }
    }

    fn ptr_eq(&self, other: &Storage) -> bool {
        match (self, other) {
            (Self::Small(a), Self::Small(b)) => Arc::ptr_eq(a, b),
            (Self::Indexed(a), Self::Indexed(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

// Documents move between the editor's threads; fragments must stay
// shareable, and small, since every node holds one.
const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Fragment>();
    assert!(std::mem::size_of::<Fragment>() <= 4 * std::mem::size_of::<usize>());
};

impl Default for Fragment {
    fn default() -> Self {
        Self::empty()
    }
}

impl PartialEq for Fragment {
    fn eq(&self, other: &Self) -> bool {
        self.storage.ptr_eq(&other.storage) || self.nodes() == other.nodes()
    }
}

impl Eq for Fragment {}

impl fmt::Display for Fragment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<")?;
        self.fmt_inner(f)?;
        f.write_str(">")
    }
}

impl fmt::Debug for Fragment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl From<Vec<Node>> for Fragment {
    fn from(nodes: Vec<Node>) -> Self {
        let mut joined: Vec<Node> = Vec::with_capacity(nodes.len());
        for node in nodes {
            if node.is_text() && node.node_size() == 0 {
                continue;
            }
            if let Some(last) = joined.last_mut()
                && node.is_text()
                && last.same_markup(&node)
            {
                let text = format!("{}{}", last.text().unwrap_or(""), node.text().unwrap_or(""));
                *last = last.with_text(text);
                continue;
            }
            joined.push(node);
        }
        Self::from_joined(joined)
    }
}

impl From<Node> for Fragment {
    fn from(node: Node) -> Self {
        Self::from(vec![node])
    }
}

impl From<Option<Node>> for Fragment {
    fn from(node: Option<Node>) -> Self {
        node.map_or_else(Self::empty, Self::from)
    }
}

impl<'a> IntoIterator for &'a Fragment {
    type Item = &'a Node;
    type IntoIter = std::slice::Iter<'a, Node>;

    fn into_iter(self) -> Self::IntoIter {
        self.nodes().iter()
    }
}

impl Fragment {
    /// A fragment of nodes known to be joined already.
    ///
    /// Indexes the children's offsets when there are
    /// [`INDEX_MIN_CHILDREN`] or more.
    pub(crate) fn from_joined(nodes: Vec<Node>) -> Self {
        if nodes.len() < INDEX_MIN_CHILDREN {
            let size = nodes.iter().map(Node::node_size).sum();
            return Self {
                storage: Storage::Small(nodes.into()),
                size,
            };
        }
        let mut size = 0;
        let ends: Box<[usize]> = nodes
            .iter()
            .map(|node| {
                size += node.node_size();
                size
            })
            .collect();
        Self {
            storage: Storage::Indexed(Arc::new(IndexedFragment {
                nodes: nodes.into_boxed_slice(),
                ends,
            })),
            size,
        }
    }

    /// The empty fragment.
    pub fn empty() -> Self {
        Self {
            storage: Storage::Small(Arc::from([])),
            size: 0,
        }
    }

    fn nodes(&self) -> &[Node] {
        self.storage.nodes()
    }

    /// The offset where the child at `index` starts (`index` up to the
    /// child count, which gives the size).
    pub(crate) fn offset_at(&self, index: usize) -> usize {
        match &self.storage {
            Storage::Indexed(indexed) => index.checked_sub(1).map_or(0, |i| indexed.ends[i]),
            Storage::Small(nodes) => nodes[..index].iter().map(Node::node_size).sum(),
        }
    }

    /// Its size: the sum of its children's sizes.
    pub fn size(&self) -> usize {
        self.size
    }

    /// The number of its children.
    pub fn child_count(&self) -> usize {
        self.nodes().len()
    }

    /// Its children.
    pub fn children(&self) -> &[Node] {
        self.nodes()
    }

    /// Its children, in order.
    pub fn iter(&self) -> std::slice::Iter<'_, Node> {
        self.nodes().iter()
    }

    /// The child at `index`; panics past the end.
    pub fn child(&self, index: usize) -> &Node {
        &self.nodes()[index]
    }

    /// The child at `index`, if any.
    pub fn maybe_child(&self, index: usize) -> Option<&Node> {
        self.nodes().get(index)
    }

    /// Its first child.
    pub fn first_child(&self) -> Option<&Node> {
        self.nodes().first()
    }

    /// Its last child.
    pub fn last_child(&self) -> Option<&Node> {
        self.nodes().last()
    }

    /// Calls `f` for every node overlapping `from..to` (relative to its
    /// start), with its position, parent and index; descends into a node's
    /// content unless `f` returns false.
    pub fn nodes_between(&self, from: usize, to: usize, f: &mut NodeVisitor<'_>) {
        self.nodes_between_at(from, to, f, 0, None)
    }

    /// [`Fragment::nodes_between`] with positions offset by `node_start` and
    /// `parent` passed to `f` for direct children.
    pub fn nodes_between_at(
        &self,
        from: usize,
        to: usize,
        f: &mut NodeVisitor<'_>,
        node_start: usize,
        parent: Option<&Node>,
    ) {
        let mut pos = 0;
        for (i, child) in self.nodes().iter().enumerate() {
            if pos >= to {
                break;
            }
            let end = pos + child.node_size();
            if end > from && f(child, node_start + pos, parent, i) && child.content().size() > 0 {
                let start = pos + 1;
                child.content().nodes_between_at(
                    from.saturating_sub(start),
                    child.content().size().min(to.saturating_sub(start)),
                    f,
                    node_start + start,
                    Some(child),
                );
            }
            pos = end;
        }
    }

    /// Calls `f` for every descendant.
    pub fn descendants(&self, f: &mut NodeVisitor<'_>) {
        self.nodes_between(0, self.size, f)
    }

    /// The text between `from` and `to`, `block_separator` between blocks
    /// and `leaf_text` for leaves that are not text.
    pub fn text_between(
        &self,
        from: usize,
        to: usize,
        block_separator: Option<&str>,
        leaf_text: Option<&str>,
    ) -> String {
        self.text_between_with(from, to, block_separator, &mut |node, text| {
            text.push_str(
                leaf_text
                    .or(node.ty().spec().leaf_text.as_deref())
                    .unwrap_or(""),
            );
        })
        .0
    }

    /// [`Fragment::text_between`] with each leaf's text written by
    /// `leaf_text`, and whether a block that takes a separator (a
    /// textblock, or a leaf with text) starts in the range: the text has
    /// no separator before the first.
    pub(crate) fn text_between_with(
        &self,
        from: usize,
        to: usize,
        block_separator: Option<&str>,
        leaf_text: &mut dyn FnMut(&Node, &mut String),
    ) -> (String, bool) {
        let mut text = String::new();
        let mut first = true;
        // A leaf block takes a separator only when it has text, so its
        // text is known before the separator goes in.
        let mut leaf = String::new();
        self.nodes_between(from, to, &mut |node, pos, _, _| {
            let node_text: &str = if let Some(t) = node.text() {
                super::utf16_slice(t, from.max(pos) - pos, to - pos)
            } else if !node.is_leaf() {
                ""
            } else {
                leaf.clear();
                leaf_text(node, &mut leaf);
                &leaf
            };
            if node.is_block() && (node.is_leaf() && !node_text.is_empty() || node.is_textblock()) {
                if first {
                    first = false;
                } else if let Some(sep) = block_separator {
                    text.push_str(sep);
                }
            }
            text.push_str(node_text);
            true
        });
        (text, !first)
    }

    /// This fragment followed by `other`, joining texts at the seam.
    pub fn append(&self, other: &Fragment) -> Fragment {
        if other.size == 0 {
            return self.clone();
        }
        if self.size == 0 {
            return other.clone();
        }
        let mut content: Vec<Node> = self.nodes().to_vec();
        let mut rest = other.nodes();
        let last = content.last().unwrap();
        let first = &other.nodes()[0];
        if last.is_text() && last.same_markup(first) {
            let text = format!(
                "{}{}",
                last.text().unwrap_or(""),
                first.text().unwrap_or("")
            );
            let joined = last.with_text(text);
            *content.last_mut().unwrap() = joined;
            rest = &rest[1..];
        }
        content.extend(rest.iter().cloned());
        Fragment::from_joined(content)
    }

    /// The part between `from` and `to`, cutting nodes that cross them.
    pub fn cut(&self, from: usize, to: usize) -> Fragment {
        let to = to.min(self.size);
        if from == 0 && to == self.size {
            return self.clone();
        }
        let mut result = Vec::new();
        if to > from {
            let mut pos = 0;
            for child in self.nodes().iter() {
                if pos >= to {
                    break;
                }
                let end = pos + child.node_size();
                if end > from {
                    let child = if pos < from || end > to {
                        if child.is_text() {
                            child.cut(from.saturating_sub(pos), child.node_size().min(to - pos))
                        } else {
                            child.cut(
                                from.saturating_sub(pos + 1),
                                child.content().size().min(to.saturating_sub(pos + 1)),
                            )
                        }
                    } else {
                        child.clone()
                    };
                    result.push(child);
                }
                pos = end;
            }
        }
        Fragment::from_joined(result)
    }

    /// The children `from..to`.
    pub fn cut_by_index(&self, from: usize, to: usize) -> Fragment {
        if from == to {
            return Fragment::empty();
        }
        if from == 0 && to == self.nodes().len() {
            return self.clone();
        }
        Fragment::from_joined(self.nodes()[from..to].to_vec())
    }

    /// This fragment with the child at `index` replaced by `node`.
    pub fn replace_child(&self, index: usize, node: Node) -> Fragment {
        let current = &self.nodes()[index];
        if *current == node {
            return self.clone();
        }
        let mut copy = self.nodes().to_vec();
        copy[index] = node;
        Fragment::from_joined(copy)
    }

    /// This fragment with `node` added first.
    pub fn add_to_start(&self, node: Node) -> Fragment {
        Fragment::from(vec![node]).append(self)
    }

    /// This fragment with `node` added last.
    pub fn add_to_end(&self, node: Node) -> Fragment {
        self.append(&Fragment::from(vec![node]))
    }

    /// The index of the child at `pos` and that child's start. A `pos` on a
    /// boundary gives the child after it; inside a child, `round > 0` gives
    /// the one after. Positions past the end are clamped.
    pub fn find_index(&self, pos: usize, round: i32) -> (usize, usize) {
        if pos == 0 {
            return (0, 0);
        }
        if pos >= self.size {
            return (self.nodes().len(), self.size);
        }
        match &self.storage {
            Storage::Indexed(indexed) => {
                // The first child ending at or after `pos`, as the scan
                // below finds it; one exists, since `pos < size`.
                let i = indexed.ends.partition_point(|&end| end < pos);
                let end = indexed.ends[i];
                if end == pos || round > 0 {
                    return (i + 1, end);
                }
                (i, self.offset_at(i))
            }
            Storage::Small(nodes) => find_index_linear(nodes, pos, round, self.size),
        }
    }

    /// The position where this fragment and `other` start to differ.
    pub fn find_diff_start(&self, other: &Fragment, pos: usize) -> Option<usize> {
        let mut pos = pos;
        let mut i = 0;
        loop {
            if i == self.child_count() || i == other.child_count() {
                return (self.child_count() != other.child_count()).then_some(pos);
            }
            let (a, b) = (self.child(i), other.child(i));
            if a == b {
                pos += a.node_size();
                i += 1;
                continue;
            }
            if !a.same_markup(b) {
                return Some(pos);
            }
            if let (Some(ta), Some(tb)) = (a.text(), b.text())
                && ta != tb
            {
                let mut p = pos;
                for (ca, cb) in ta.chars().zip(tb.chars()) {
                    if ca != cb {
                        break;
                    }
                    p += ca.len_utf16();
                }
                return Some(p);
            }
            if (a.content().size() > 0 || b.content().size() > 0)
                && let Some(inner) = a.content().find_diff_start(b.content(), pos + 1)
            {
                return Some(inner);
            }
            pos += a.node_size();
            i += 1;
        }
    }

    /// ProseMirror's JSON: an array of nodes, or null when empty.
    pub fn to_json(&self) -> Value {
        if self.nodes().is_empty() {
            Value::Null
        } else {
            Value::Array(self.nodes().iter().map(Node::to_json).collect())
        }
    }

    /// Reads ProseMirror's JSON (an array of nodes, or null).
    pub fn from_json(schema: &Schema, json: &Value) -> Result<Fragment, SchemaError> {
        match json {
            Value::Null => Ok(Fragment::empty()),
            Value::Array(items) => Ok(Fragment::from(
                items
                    .iter()
                    .map(|v| Node::from_json(schema, v))
                    .collect::<Result<Vec<_>, _>>()?,
            )),
            _ => Err(SchemaError::Json(
                "Invalid input for Fragment.fromJSON".into(),
            )),
        }
    }

    pub(crate) fn fmt_inner(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, node) in self.nodes().iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            fmt::Display::fmt(node, f)?;
        }
        Ok(())
    }
}

/// [`Fragment::find_index`] by scanning `nodes` (of total size `size`),
/// for `0 < pos < size`.
fn find_index_linear(nodes: &[Node], pos: usize, round: i32, size: usize) -> (usize, usize) {
    let mut cur = 0;
    for (i, child) in nodes.iter().enumerate() {
        let end = cur + child.node_size();
        if end >= pos {
            if end == pos || round > 0 {
                return (i + 1, end);
            }
            return (i, cur);
        }
        cur = end;
    }
    (nodes.len(), size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_editor::model::test_schema::*;

    #[test]
    fn joins_texts_and_drops_empty() {
        let s = schema();
        let f = Fragment::from(vec![
            t(&s, "a"),
            t(&s, ""),
            t(&s, "b"),
            tm(&s, "c", &["em"]),
        ]);
        assert_eq!(f.child_count(), 2);
        assert_eq!(f.size(), 3);
        assert_eq!(f.child(0).text(), Some("ab"));
        let g = f.append(&Fragment::from(tm(&s, "d", &["em"])));
        assert_eq!(g.child_count(), 2);
        assert_eq!(g.child(1).text(), Some("cd"));
    }

    #[test]
    fn cut_and_find_index() {
        let s = schema();
        let f = Fragment::from(vec![
            p(&s, vec![t(&s, "hello")]),
            p(&s, vec![t(&s, "world")]),
        ]);
        assert_eq!(f.size(), 14);
        assert_eq!(f.find_index(0, -1), (0, 0));
        assert_eq!(f.find_index(3, -1), (0, 0));
        assert_eq!(f.find_index(3, 1), (1, 7));
        assert_eq!(f.find_index(7, -1), (1, 7));
        assert_eq!(f.find_index(14, -1), (2, 14));
        let c = f.cut(3, 10);
        assert_eq!(c.to_string(), "<paragraph(\"llo\"), paragraph(\"wo\")>");
        assert_eq!(c.size(), 9);
        assert_eq!(f.cut(0, 14), f);
        assert_eq!(f.text_between(0, 14, Some("\n"), None), "hello\nworld");
        assert_eq!(f.text_between(3, 10, Some("|"), None), "llo|wo");
    }

    /// The original linear `find_index`, the reference for the indexed one.
    fn find_index_reference(f: &Fragment, pos: usize, round: i32) -> (usize, usize) {
        if pos == 0 {
            return (0, 0);
        }
        if pos >= f.size() {
            return (f.child_count(), f.size());
        }
        find_index_linear(f.children(), pos, round, f.size())
    }

    #[test]
    fn indexed_find_index_matches_linear_scan() {
        let s = schema();
        // Blocks of varied sizes (a leaf of 1 among paragraphs of 2 and
        // more), and inline content of texts that do not join.
        let blocks: Vec<Node> = (0..40)
            .map(|i| match i % 3 {
                0 => n(&s, "horizontal_rule", vec![]),
                1 => p(&s, vec![]),
                _ => p(&s, vec![t(&s, &"x".repeat(i))]),
            })
            .collect();
        let inline: Vec<Node> = (0..40)
            .map(|i| {
                let text = "y".repeat(i % 5 + 1);
                if i % 2 == 0 {
                    t(&s, &text)
                } else {
                    tm(&s, &text, &["em"])
                }
            })
            .collect();
        for nodes in [blocks, inline] {
            let indexed = Fragment::from(nodes.clone());
            assert!(matches!(indexed.storage, Storage::Indexed(_)));
            assert_eq!(indexed.child_count(), 40);
            let small = Fragment::from(nodes[..INDEX_MIN_CHILDREN - 1].to_vec());
            assert!(matches!(small.storage, Storage::Small(_)));
            for f in [&indexed, &small] {
                for pos in 0..=f.size() + 2 {
                    for round in [-1, 0, 1] {
                        assert_eq!(
                            f.find_index(pos, round),
                            find_index_reference(f, pos, round),
                            "pos {pos}, round {round}"
                        );
                    }
                }
                let mut offset = 0;
                for (i, child) in f.iter().enumerate() {
                    assert_eq!(f.offset_at(i), offset);
                    offset += child.node_size();
                }
                assert_eq!(f.offset_at(f.child_count()), f.size());
            }
            // Derived fragments keep (or drop) the index by their length.
            assert!(matches!(
                indexed.cut(1, indexed.size()).storage,
                Storage::Indexed(_)
            ));
            assert!(matches!(
                indexed.cut_by_index(0, 2).storage,
                Storage::Small(_)
            ));
            assert_eq!(indexed.append(&small).size(), indexed.size() + small.size());
            assert_eq!(indexed, Fragment::from(nodes));
        }
    }

    #[test]
    fn utf16_cut() {
        let s = schema();
        let f = Fragment::from(t(&s, "a😀中"));
        assert_eq!(f.size(), 4);
        assert_eq!(f.cut(1, 3).child(0).text(), Some("😀"));
        assert_eq!(f.cut(3, 4).child(0).text(), Some("中"));
        assert_eq!(f.text_between(1, 4, None, None), "😀中");
    }

    #[test]
    fn diff_start() {
        let s = schema();
        let a = Fragment::from(vec![p(&s, vec![t(&s, "abc")]), p(&s, vec![t(&s, "x")])]);
        let b = Fragment::from(vec![p(&s, vec![t(&s, "abd")]), p(&s, vec![t(&s, "x")])]);
        assert_eq!(a.find_diff_start(&b, 0), Some(3));
        assert_eq!(a.find_diff_start(&a.clone(), 0), None);
    }

    #[test]
    fn nodes_between_positions() {
        let s = schema();
        let d = doc(&s, vec![p(&s, vec![t(&s, "ab")]), p(&s, vec![t(&s, "cd")])]);
        let mut seen = Vec::new();
        d.nodes_between(2, 6, &mut |node, pos, parent, index| {
            seen.push((
                node.ty().name().to_owned(),
                pos,
                parent.map(|p| p.ty().name().to_owned()),
                index,
            ));
            true
        });
        assert_eq!(
            seen,
            vec![
                ("paragraph".into(), 0, Some("doc".into()), 0),
                ("text".into(), 1, Some("paragraph".into()), 0),
                ("paragraph".into(), 4, Some("doc".into()), 1),
                ("text".into(), 5, Some("paragraph".into()), 0),
            ]
        );
    }
}
