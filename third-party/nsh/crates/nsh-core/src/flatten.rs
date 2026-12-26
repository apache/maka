//! Mounting without a native view for nodes that only position children.
//!
//! A plain container that draws nothing, takes no events and sets nothing
//! but its frame still costs a backend one native view: created, inserted,
//! placed and recorded in the first frame's display list. [`Flattener`]
//! rewrites a [`MountBatch`] so such nodes ("flat" nodes) get no view at all:
//! their children are inserted into the nearest real ancestor (the "host")
//! at the summed offset of the flat nodes between them, in tree order.
//!
//! A node is flat when it is created as [`ViewKind::View`], is first
//! inserted under another `View` (real or flat), and the batch that creates
//! it has no item about it other than `Create`, `Insert`, `Remove`,
//! `Delete`, `Frame`, `Overflow` and `TreeOrder`. Anything else about a flat
//! node in a later batch (a style, events, props, a command) promotes it at
//! the start of that batch: its view is created and put in its place at the
//! frames of the batch before, and its real descendants move under it. The
//! batch's own items follow, so the frames it changes move from where the
//! views are, as one move each: under a layout animation a view moved after
//! its frame started animating would lose that animation. A move under a
//! parent that is not a `View` promotes the node where the move is.
//! Promotion is one way, and moves views: a platform keeps the focus of a
//! moved view.
//!
//! A node holding a `MenuButton`'s native button is real, or promoted when
//! the button is mounted later: Android's `Box.addChildrenForAccessibility`
//! hides that button's siblings from screen readers, as they are the content
//! it stands for. In the host it would hide the page's other views.
//!
//! Hit testing needs nothing: a flat node has no handlers, so a press falls
//! through to the host as it did through the container. Its `Overflow` area
//! is kept, not sent, and does not promote it (a child mounting outside it
//! must not move the views around a focused field, #5929): its views are
//! the host's children, so the host finds a touch on them inside its bounds,
//! and outside them through its own area, which takes in the flat node's.
//! A promoted node gets the area it last had. Nodes created while
//! a layout animation for insertions is active stay real, so they animate as
//! one view.
//!
//! The batch the core produced is the logical tree; only the platform sees
//! the rewritten one. Design and measurements: longbridge/nsh-docs
//! `dev/android.md`, "Fewer views".

use rustc_hash::{FxHashMap, FxHashSet};

use crate::{
    geometry::{Bounds, Point, Points, Size},
    mount::{MountBatch, MountItem, ViewKind},
    ops::NodeId,
    platform::MENU_BUTTON_COMPONENT,
};

#[derive(Debug)]
struct Node {
    kind: ViewKind,
    flat: bool,
    parent: Option<NodeId>,
    children: Vec<NodeId>,
    frame: Option<Bounds<Points>>,
    /// While flat: the `Overflow` area last mounted for it, sent if it is
    /// promoted.
    overflow: Option<Bounds<Points>>,
    /// The frame last sent for it while real, in its host's coordinates.
    sent: Option<Bounds<Points>>,
}

/// What a batch says of a node ([`Flattener::choose`]).
#[derive(Debug, Default)]
struct Mention {
    /// Created in the batch, as this kind.
    created: Option<ViewKind>,
    /// Inserted somewhere already: only the first place decides.
    inserted: bool,
    /// First inserted where a flat node can be.
    fits: bool,
    /// An item other than those a flat node takes is about it.
    needs_view: bool,
}

/// Keeps the logical tree of one root's views and rewrites its batches so
/// layout-only nodes get no native view (module docs).
#[derive(Debug, Default)]
pub struct Flattener {
    nodes: FxHashMap<NodeId, Node>,
}

impl Flattener {
    /// A flattener that knows no views yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `id` is mounted without a native view.
    pub fn is_flat(&self, id: NodeId) -> bool {
        self.nodes.get(&id).is_some_and(|n| n.flat)
    }

    /// The node whose view stands for `id`, for lookups by node id outside
    /// batches (an anchor, bounds): `id` itself when it has a view; for a
    /// flat node its host, with the node's origin in the host and its size.
    pub fn resolve(&self, id: NodeId) -> (NodeId, Option<Point<Points>>, Option<Size<Points>>) {
        let Some(node) = self.nodes.get(&id).filter(|n| n.flat) else {
            return (id, None, None);
        };
        let Some(parent) = node.parent else {
            return (id, None, None);
        };
        let host = self.host(parent);
        let offset = self.offset(id);
        let frame = node.frame.unwrap_or_default();
        let at = Point {
            x: Points(offset.x.0 + frame.origin.x.0),
            y: Points(offset.y.0 + frame.origin.y.0),
        };
        (host, Some(at), Some(frame.size))
    }

    /// Rewrite `batch` in place for the platform.
    pub fn rewrite(&mut self, batch: &mut MountBatch) {
        let (flat, around_buttons) = self.choose(&batch.items);
        // A released subtree's children need not leave their parent's list
        // one by one (quadratic for a large one): the parent goes too.
        let deleting: FxHashSet<NodeId> = batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Delete { id } => Some(*id),
                _ => None,
            })
            .collect();
        let items = std::mem::take(&mut batch.items);
        let mut out = Vec::with_capacity(items.len());
        // Before the batch's own items (module docs).
        for id in items.iter().filter_map(promoted_by).chain(around_buttons) {
            if self.is_flat(id) {
                self.promote(id, &mut out);
            }
        }
        for item in items {
            self.apply(item, &flat, &deleting, &mut out);
        }
        batch.items = out;
    }

    /// The nodes this batch creates that can be flat, and those it inserts
    /// a `MenuButton`'s native button into, which cannot (module docs).
    fn choose(&self, items: &[MountItem]) -> (FxHashSet<NodeId>, Vec<NodeId>) {
        let mut mentions: FxHashMap<NodeId, Mention> = FxHashMap::default();
        let mut buttons: FxHashSet<NodeId> = FxHashSet::default();
        let mut animating_inserts = false;
        for item in items {
            match item {
                MountItem::Component { id, name } if **name == *MENU_BUTTON_COMPONENT => {
                    buttons.insert(*id);
                }
                MountItem::Create { id, kind } => {
                    mentions.entry(*id).or_default().created = Some(*kind);
                }
                MountItem::Insert { parent, child, .. } => {
                    let mention = mentions.entry(*child).or_default();
                    if std::mem::replace(&mut mention.inserted, true)
                        || mention.created != Some(ViewKind::View)
                        || animating_inserts
                    {
                        continue;
                    }
                    let parent_kind = mentions
                        .get(parent)
                        .and_then(|m| m.created)
                        .or_else(|| self.nodes.get(parent).map(|n| n.kind));
                    if parent_kind == Some(ViewKind::View)
                        && let Some(mention) = mentions.get_mut(child)
                    {
                        mention.fits = true;
                    }
                }
                MountItem::LayoutAnimation(animation) => {
                    animating_inserts = animation.create.is_some();
                }
                MountItem::Remove { .. }
                | MountItem::Delete { .. }
                | MountItem::Frame { .. }
                | MountItem::Overflow { .. }
                | MountItem::TreeOrder(_) => {}
                other => {
                    if let Some(id) = subject(other) {
                        mentions.entry(id).or_default().needs_view = true;
                    }
                }
            }
        }
        let mut around_buttons = Vec::new();
        if !buttons.is_empty() {
            for item in items {
                if let MountItem::Insert { parent, child, .. } = item
                    && buttons.contains(child)
                {
                    mentions.entry(*parent).or_default().needs_view = true;
                    around_buttons.push(*parent);
                }
            }
        }
        let flat = mentions
            .into_iter()
            .filter(|(_, m)| m.fits && !m.needs_view)
            .map(|(id, _)| id)
            .collect();
        (flat, around_buttons)
    }

    fn apply(
        &mut self,
        item: MountItem,
        flat: &FxHashSet<NodeId>,
        deleting: &FxHashSet<NodeId>,
        out: &mut Vec<MountItem>,
    ) {
        match item {
            MountItem::Create { id, kind } => {
                let is_flat = flat.contains(&id);
                self.nodes.insert(
                    id,
                    Node {
                        kind,
                        flat: is_flat,
                        parent: None,
                        children: Vec::new(),
                        frame: None,
                        overflow: None,
                        sent: None,
                    },
                );
                if !is_flat {
                    out.push(MountItem::Create { id, kind });
                }
            }
            MountItem::Insert {
                parent,
                child,
                before,
            } => self.insert(parent, child, before, out),
            MountItem::Remove { id } => {
                self.detach(id);
                self.remove_views(id, out);
            }
            MountItem::Delete { id } => {
                let parent = self.nodes.get(&id).and_then(|n| n.parent);
                if parent.is_some_and(|p| deleting.contains(&p)) {
                    if let Some(n) = self.nodes.get_mut(&id) {
                        n.parent = None;
                    }
                } else {
                    self.detach(id);
                }
                if let Some(node) = self.nodes.remove(&id) {
                    for child in node.children {
                        if let Some(c) = self.nodes.get_mut(&child) {
                            c.parent = None;
                        }
                    }
                    if node.flat {
                        return;
                    }
                }
                out.push(MountItem::Delete { id });
            }
            MountItem::Frame { id, frame } => {
                let Some(node) = self.nodes.get_mut(&id) else {
                    out.push(MountItem::Frame { id, frame });
                    return;
                };
                let moved = node.frame.map(|f| f.origin) != Some(frame.origin);
                node.frame = Some(frame);
                if node.flat {
                    if moved {
                        for d in self.real_descendants(id) {
                            self.sync_frame(d, false, out);
                        }
                    }
                } else {
                    self.sync_frame(id, true, out);
                }
            }
            MountItem::Overflow { id, extent } => match self.nodes.get_mut(&id) {
                Some(node) if node.flat => node.overflow = extent,
                _ => out.push(MountItem::Overflow { id, extent }),
            },
            MountItem::TreeOrder(mut order) => {
                order.retain(|id| !self.is_flat(*id));
                out.push(MountItem::TreeOrder(order));
            }
            // A flat node it names was promoted as the batch began.
            other => out.push(other),
        }
    }

    fn insert(
        &mut self,
        parent: NodeId,
        child: NodeId,
        before: Option<NodeId>,
        out: &mut Vec<MountItem>,
    ) {
        let parent_is_view = self.nodes.get(&parent).map(|n| n.kind) == Some(ViewKind::View);
        if self.is_flat(child) && !parent_is_view {
            self.promote(child, out);
        }
        let was_attached = self.nodes.get(&child).is_some_and(|c| c.parent.is_some());
        self.detach(child);
        if let Some(c) = self.nodes.get_mut(&child) {
            c.parent = Some(parent);
        }
        let Some(p) = self.nodes.get_mut(&parent) else {
            // A parent this flattener never saw created (the root, a
            // window's views): it and the child are real, as sent.
            out.push(MountItem::Insert {
                parent,
                child,
                before,
            });
            return;
        };
        let at = before
            .and_then(|b| p.children.iter().position(|c| *c == b))
            .unwrap_or(p.children.len());
        p.children.insert(at, child);
        let host = self.host(parent);
        if self.is_flat(host) {
            // Under a flat subtree not in the tree yet: its views go in when
            // it does, and leave where they were until then.
            if was_attached {
                self.remove_views(child, out);
            }
            return;
        }
        // Between real views the core's sibling is already the right one.
        let below = if host == parent && before.is_none_or(|b| !self.is_flat(b)) {
            before
        } else {
            self.next_real_after(child, host)
        };
        let views = if self.is_flat(child) {
            self.real_descendants(child)
        } else {
            vec![child]
        };
        for view in views {
            out.push(MountItem::Insert {
                parent: host,
                child: view,
                before: below,
            });
            self.sync_frame(view, false, out);
        }
    }

    /// Detach `id` from its logical parent's children.
    fn detach(&mut self, id: NodeId) {
        let Some(parent) = self.nodes.get_mut(&id).and_then(|n| n.parent.take()) else {
            return;
        };
        if let Some(p) = self.nodes.get_mut(&parent)
            && let Some(at) = p.children.iter().rposition(|c| *c == id)
        {
            p.children.remove(at);
        }
    }

    fn remove_views(&mut self, id: NodeId, out: &mut Vec<MountItem>) {
        if self.is_flat(id) {
            for view in self.real_descendants(id) {
                out.push(MountItem::Remove { id: view });
            }
        } else {
            out.push(MountItem::Remove { id });
        }
    }

    /// Give flat `id` its view: create it where it is and move its real
    /// descendants under it.
    fn promote(&mut self, id: NodeId, out: &mut Vec<MountItem>) {
        let moved = self.real_descendants(id);
        let Some(node) = self.nodes.get_mut(&id) else {
            return;
        };
        node.flat = false;
        let kind = node.kind;
        let parent = node.parent;
        let overflow = node.overflow.take();
        out.push(MountItem::Create { id, kind });
        if let Some(parent) = parent {
            let host = self.host(parent);
            if !self.is_flat(host) {
                let below = self.next_real_after(id, host);
                out.push(MountItem::Insert {
                    parent: host,
                    child: id,
                    before: below,
                });
            }
        }
        self.sync_frame(id, false, out);
        if overflow.is_some() {
            out.push(MountItem::Overflow {
                id,
                extent: overflow,
            });
        }
        for view in moved {
            out.push(MountItem::Insert {
                parent: id,
                child: view,
                before: None,
            });
            self.sync_frame(view, false, out);
        }
    }

    /// The nearest real node at or above `id` (`id` itself when unknown).
    fn host(&self, mut id: NodeId) -> NodeId {
        while let Some(node) = self.nodes.get(&id) {
            match node.parent {
                Some(parent) if node.flat => id = parent,
                _ => break,
            }
        }
        id
    }

    /// The offset of `id`'s frame origin in its host: the summed origins of
    /// the flat nodes between them. A modal's root is placed against its
    /// window, not its parent, so it has no offset (#5904).
    fn offset(&self, id: NodeId) -> Point<Points> {
        let mut x = 0.0;
        let mut y = 0.0;
        let mut at = self
            .nodes
            .get(&id)
            .filter(|n| n.kind != ViewKind::Modal)
            .and_then(|n| n.parent);
        while let Some(p) = at {
            let Some(node) = self.nodes.get(&p) else {
                break;
            };
            if !node.flat {
                break;
            }
            if let Some(f) = node.frame {
                x += f.origin.x.0;
                y += f.origin.y.0;
            }
            at = node.parent;
        }
        Point {
            x: Points(x),
            y: Points(y),
        }
    }

    /// Send real `id`'s frame in its host's coordinates (unless already sent,
    /// or `force`).
    fn sync_frame(&mut self, id: NodeId, force: bool, out: &mut Vec<MountItem>) {
        let Some(frame) = self.nodes.get(&id).and_then(|n| n.frame) else {
            return;
        };
        let offset = self.offset(id);
        let placed = Bounds {
            origin: Point {
                x: Points(frame.origin.x.0 + offset.x.0),
                y: Points(frame.origin.y.0 + offset.y.0),
            },
            size: frame.size,
        };
        let Some(node) = self.nodes.get_mut(&id) else {
            return;
        };
        if !force && node.sent == Some(placed) {
            return;
        }
        node.sent = Some(placed);
        out.push(MountItem::Frame { id, frame: placed });
    }

    /// The topmost real nodes inside flat `id`, in tree order.
    fn real_descendants(&self, id: NodeId) -> Vec<NodeId> {
        let mut views = Vec::new();
        if let Some(node) = self.nodes.get(&id) {
            for child in &node.children {
                self.collect_real(*child, &mut views);
            }
        }
        views
    }

    fn collect_real(&self, id: NodeId, views: &mut Vec<NodeId>) {
        match self.nodes.get(&id) {
            Some(node) if node.flat => {
                for child in &node.children {
                    self.collect_real(*child, views);
                }
            }
            _ => views.push(id),
        }
    }

    fn first_real(&self, id: NodeId) -> Option<NodeId> {
        match self.nodes.get(&id) {
            Some(node) if node.flat => node.children.iter().find_map(|c| self.first_real(*c)),
            _ => Some(id),
        }
    }

    /// The first real view after `id`'s subtree among `host`'s views, the
    /// sibling to insert `id`'s views below (`None`: on top).
    fn next_real_after(&self, mut id: NodeId, host: NodeId) -> Option<NodeId> {
        loop {
            let parent = self.nodes.get(&id)?.parent?;
            let siblings = &self.nodes.get(&parent)?.children;
            // From the end: the usual case is a child just appended.
            let at = siblings.iter().rposition(|c| *c == id)?;
            if let Some(found) = siblings[at + 1..].iter().find_map(|s| self.first_real(*s)) {
                return Some(found);
            }
            if parent == host {
                return None;
            }
            id = parent;
        }
    }
}

/// The node an item promotes when that node is flat: the one it is about,
/// unless the item is one a flat node takes (module docs).
fn promoted_by(item: &MountItem) -> Option<NodeId> {
    match item {
        MountItem::Create { .. }
        | MountItem::Insert { .. }
        | MountItem::Remove { .. }
        | MountItem::Delete { .. }
        | MountItem::Frame { .. }
        | MountItem::Overflow { .. }
        | MountItem::TreeOrder(_) => None,
        other => subject(other),
    }
}

/// The view an item is about, for the items that name one.
fn subject(item: &MountItem) -> Option<NodeId> {
    use MountItem as M;
    Some(match item {
        M::Create { id, .. }
        | M::TrackStates { id, .. }
        | M::ProjectStates { id, .. }
        | M::Remove { id }
        | M::Delete { id }
        | M::Frame { id, .. }
        | M::FrameFrom { id, .. }
        | M::FrameContent { id, .. }
        | M::Overflow { id, .. }
        | M::ViewStyle { id, .. }
        | M::Text { id, .. }
        | M::Events { id, .. }
        | M::Image { id, .. }
        | M::ScrollConfig { id, .. }
        | M::ScrollContent { id, .. }
        | M::ScrollBy { id, .. }
        | M::StickyCells { id, .. }
        | M::ScrollBehavior { id, .. }
        | M::Refreshing { id, .. }
        | M::Canvas { id, .. }
        | M::Shader { id, .. }
        | M::GpuView { id, .. }
        | M::ShaderTransition { id, .. }
        | M::NavShader { id, .. }
        | M::ShaderInput { id }
        | M::AnimationBindings { id, .. }
        | M::Gestures { id, .. }
        | M::ViewProps { id, .. }
        | M::AccessibilityLabel { id, .. }
        | M::Input { id, .. }
        | M::InputValue { id, .. }
        | M::InputContent { id, .. }
        | M::ScreenConfig { id, .. }
        | M::NativeProps { id, .. }
        | M::ModalConfig { id, .. }
        | M::Component { id, .. }
        | M::ComponentPropSlots { id, .. }
        | M::ComponentProps { id, .. }
        | M::Command { id, .. } => *id,
        M::Insert { child, .. } => *child,
        M::TreeOrder(_)
        | M::LayoutDirection { .. }
        | M::Appearance { .. }
        | M::Keymap(_)
        | M::LayoutAnimation(_)
        | M::Animation(_) => return None,
    })
}

#[cfg(test)]
#[path = "flatten_tests.rs"]
mod tests;
