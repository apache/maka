//! Dense host nodes and typed operations for compiled JSX. Values stay
//! browser values; props cross through the shared Rust decoders.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use nsh_core::{
    EventKind, NodeId, Op, Prop, Tag, element::PropError, id_table::IdTable, js::host::HostInput,
    reactive::TextBinding,
};

use super::{
    bindings::Bindings,
    compat,
    modules::Modules,
    protocol,
    values::{Args, Value, invoke},
};

struct Node {
    text: Option<String>,
    tag: Option<Tag>,
    parent: Option<NodeId>,
    /// Child JS value retained while this node is mounted under `parent`.
    mounted: Option<Value>,
    first_child: Option<NodeId>,
    last_child: Option<NodeId>,
    prev_sibling: Option<NodeId>,
    next_sibling: Option<NodeId>,
    /// A scroll view's content container, once `contentStyle` /
    /// `contentClass` made it: its children are inserted into it.
    content: Option<NodeId>,
    /// The reactive owner that created this node has been disposed.
    disposed: bool,
    /// This node was explicitly removed from a parent via `remove_child`.
    removed: bool,
    /// What effects gave it that the user can type over ([`Dom::edited`]).
    texts: Option<Box<Texts>>,
}
/// What effects give a node that the user can type over, and the effects.
enum Texts {
    /// An input's `value`.
    Input { text: String, binding: TextBinding },
    /// The props of a Rust component that an input in it may show: each one's
    /// name, and an effect that returns it (`components.js`'s `typed`).
    Component {
        spec: usize,
        props: Vec<(String, TextBinding)>,
    },
}
pub(super) struct Dom {
    bindings: Rc<Bindings>,
    /// Live nodes by `id >> 1` (root `1` at slot `0`, even host IDs `2, 4, …`
    /// at `1, 2, …`), matching `nsh-js`'s `Dom`.
    nodes: RefCell<IdTable<Node>>,
    /// Detached, disposed nodes queued to emit `Op::Release` once the active
    /// browser call unwinds (after sibling cleanups and removals finish).
    pending_releases: RefCell<Vec<NodeId>>,
    next: Cell<u32>,
    warnings: RefCell<protocol::Warnings>,
}
impl Dom {
    #[inline]
    fn slot(id: NodeId) -> Option<usize> {
        if id == 1 {
            Some(0)
        } else if id >= 2 && id & 1 == 0 {
            Some((id >> 1) as usize)
        } else {
            None
        }
    }
    pub(super) fn new(bindings: Rc<Bindings>) -> Self {
        let mut nodes = IdTable::new();
        nodes.insert(
            0,
            Node {
                text: None,
                tag: Some(Tag::View),
                parent: None,
                mounted: None,
                first_child: None,
                last_child: None,
                prev_sibling: None,
                next_sibling: None,
                content: None,
                disposed: false,
                removed: false,
                texts: None,
            },
        );
        Self {
            bindings,
            nodes: RefCell::new(nodes),
            pending_releases: RefCell::default(),
            next: Cell::new(2),
            warnings: RefCell::default(),
        }
    }
    fn id(value: &Value) -> Result<NodeId, PropError> {
        value
            .node()
            .ok_or_else(|| PropError("nsh: not a node".into()))
    }
    fn new_node(&self, tag: Option<Tag>, text: Option<String>) -> Result<Value, PropError> {
        let id = self.next.get();
        let next = id
            .checked_add(2)
            .ok_or_else(|| PropError("node IDs exhausted".into()))?;
        self.next.set(next);
        {
            self.nodes.borrow_mut().insert(
                (id >> 1) as usize,
                Node {
                    text: text.clone(),
                    tag,
                    parent: None,
                    mounted: None,
                    first_child: None,
                    last_child: None,
                    prev_sibling: None,
                    next_sibling: None,
                    content: None,
                    disposed: false,
                    removed: false,
                    texts: None,
                },
            );
        }
        let op = match text {
            Some(text) => Op::CreateText { id, text },
            None => Op::Create {
                id,
                tag: tag.unwrap_or(Tag::View),
            },
        };
        self.bindings.ops.borrow_mut().push(op);
        Value::checked(invoke(39, id, u32::from(tag.is_none()), 0, 0.0))
    }
    /// Where `child` goes when it is inserted into or removed from `parent`:
    /// a scroll view's content container once it has one (but for the
    /// container itself), as QuickJS' renderer does (`content_of` in
    /// nsh-js' `dom.rs`). Unlike that one it does not look the container up
    /// among the children: apps never hold its node, so it stays there.
    fn content_of(&self, parent: NodeId, child: NodeId) -> NodeId {
        let Some(slot) = Self::slot(parent) else {
            return parent;
        };
        match self.nodes.borrow().get(slot).and_then(|n| n.content) {
            Some(content) if content != child => content,
            _ => parent,
        }
    }
    /// Unlinks `id` from its current parent's child list in O(1) and returns
    /// the retained child value for dropping outside the `nodes` borrow.
    fn unlink_child(nodes: &mut IdTable<Node>, parent: NodeId, id_slot: usize) -> Option<Value> {
        let (prev, next, old) = {
            let child = nodes.get_mut(id_slot)?;
            if child.parent != Some(parent) {
                return None;
            }
            child.parent = None;
            (
                child.prev_sibling.take(),
                child.next_sibling.take(),
                child.mounted.take(),
            )
        };
        let parent_slot = Self::slot(parent);
        if let Some(prev_id) = prev {
            if let Some(prev_slot) = Self::slot(prev_id)
                && let Some(prev_node) = nodes.get_mut(prev_slot)
            {
                prev_node.next_sibling = next;
            }
        } else if let Some(slot) = parent_slot
            && let Some(parent_node) = nodes.get_mut(slot)
        {
            parent_node.first_child = next;
        }
        if let Some(next_id) = next {
            if let Some(next_slot) = Self::slot(next_id)
                && let Some(next_node) = nodes.get_mut(next_slot)
            {
                next_node.prev_sibling = prev;
            }
        } else if let Some(slot) = parent_slot
            && let Some(parent_node) = nodes.get_mut(slot)
        {
            parent_node.last_child = prev;
        }
        old
    }
    /// Links detached `id` into `parent`'s child list immediately before
    /// `before` (or at the tail when `before` is `None`) in O(1).
    fn link_child_before(
        nodes: &mut IdTable<Node>,
        parent: NodeId,
        parent_slot: usize,
        id: NodeId,
        id_slot: usize,
        child: Value,
        before: Option<NodeId>,
    ) {
        let prev = if let Some(before_id) = before {
            let before_slot = Self::slot(before_id).unwrap();
            nodes.get_mut(before_slot).unwrap().prev_sibling.replace(id)
        } else {
            nodes.get_mut(parent_slot).unwrap().last_child.replace(id)
        };
        if let Some(prev_id) = prev {
            let prev_slot = Self::slot(prev_id).unwrap();
            nodes.get_mut(prev_slot).unwrap().next_sibling = Some(id);
        } else {
            nodes.get_mut(parent_slot).unwrap().first_child = Some(id);
        }
        let child_node = nodes.get_mut(id_slot).unwrap();
        child_node.parent = Some(parent);
        child_node.prev_sibling = prev;
        child_node.next_sibling = before;
        child_node.mounted = Some(child);
        child_node.removed = false;
    }
    /// The content container of scroll view `id`, made on first use: a view
    /// its children move into, which `contentStyle` / `contentClass` style.
    fn scroll_content(&self, id: NodeId) -> Result<NodeId, PropError> {
        let slot = Self::slot(id).ok_or_else(|| PropError("released node".into()))?;
        let (first_child, child_ids) = {
            let nodes = self.nodes.borrow();
            let node = nodes
                .get(slot)
                .ok_or_else(|| PropError("released node".into()))?;
            if let Some(content) = node.content {
                return Ok(content);
            }
            let mut ids = Vec::new();
            let mut cur = node.first_child;
            while let Some(cid) = cur {
                ids.push(cid);
                cur = Self::slot(cid)
                    .and_then(|s| nodes.get(s))
                    .and_then(|n| n.next_sibling);
            }
            (node.first_child, ids)
        };
        let value = self.new_node(Some(Tag::View), None)?;
        let content = Self::id(&value)?;
        self.insert_at(id, value, content, first_child)?;
        let content_slot = Self::slot(content).unwrap();
        {
            let mut nodes = self.nodes.borrow_mut();
            if let Some(node) = nodes.get_mut(slot) {
                node.content = Some(content);
            }
            for child_id in &child_ids {
                if let Some(child_slot) = Self::slot(*child_id)
                    && let Some(mounted) = Self::unlink_child(&mut nodes, id, child_slot)
                {
                    Self::link_child_before(
                        &mut nodes,
                        content,
                        content_slot,
                        *child_id,
                        child_slot,
                        mounted,
                        None,
                    );
                }
            }
        }
        let mut ops = self.bindings.ops.borrow_mut();
        for child_id in child_ids {
            ops.push(Op::Insert {
                parent: content,
                child: child_id,
                before: None,
            });
        }
        Ok(content)
    }
    fn insert(
        &self,
        parent: NodeId,
        child: Value,
        before: Option<NodeId>,
    ) -> Result<(), PropError> {
        let id = Self::id(&child)?;
        let parent = self.content_of(parent, id);
        self.insert_at(parent, child, id, before)
    }
    /// Inserts `child` (node `id`) into `parent` itself, never its content
    /// container.
    fn insert_at(
        &self,
        parent: NodeId,
        child: Value,
        id: NodeId,
        before: Option<NodeId>,
    ) -> Result<(), PropError> {
        if id == 1 {
            return Err(PropError("cannot insert the root".into()));
        }
        let old = {
            let mut nodes = self.nodes.borrow_mut();
            let mut ancestor = Some(parent);
            let parent_slot =
                Self::slot(parent).ok_or_else(|| PropError("released parent node".into()))?;
            let id_slot = Self::slot(id).ok_or_else(|| PropError("released child node".into()))?;
            while let Some(next) = ancestor {
                if next == id {
                    return Err(PropError("cannot insert a node into its descendant".into()));
                }
                let next_slot =
                    Self::slot(next).ok_or_else(|| PropError("released parent node".into()))?;
                ancestor = nodes
                    .get(next_slot)
                    .ok_or_else(|| PropError("released parent node".into()))?
                    .parent;
            }
            if let Some(before) = before {
                if before == id {
                    return Ok(());
                }
                if Self::slot(before)
                    .and_then(|s| nodes.get(s))
                    .and_then(|n| n.parent)
                    != Some(parent)
                {
                    return Err(PropError("insertion anchor has another parent".into()));
                }
            }
            let child_node = nodes
                .get(id_slot)
                .ok_or_else(|| PropError("released child node".into()))?;
            let previous = child_node.parent;
            if previous == Some(parent) && child_node.next_sibling == before {
                return Ok(());
            }
            let old = previous.and_then(|p| Self::unlink_child(&mut nodes, p, id_slot));
            Self::link_child_before(&mut nodes, parent, parent_slot, id, id_slot, child, before);
            old
        };
        drop(old);
        self.bindings.ops.borrow_mut().push(Op::Insert {
            parent,
            child: id,
            before,
        });
        Ok(())
    }
    fn set_text(&self, id: NodeId, text: String) -> Result<(), PropError> {
        let changed = {
            let slot = Self::slot(id).ok_or_else(|| PropError("released text node".into()))?;
            let mut nodes = self.nodes.borrow_mut();
            let node = nodes
                .get_mut(slot)
                .ok_or_else(|| PropError("released text node".into()))?;
            if node.text.as_deref() == Some(&text) {
                false
            } else {
                node.text = Some(text.clone());
                true
            }
        };
        if changed {
            self.bindings
                .ops
                .borrow_mut()
                .push(Op::SetText { id, text });
        }
        Ok(())
    }
    fn flatten(
        &self,
        value: Value,
        previous: &[Value],
        out: &mut Vec<Value>,
        depth: usize,
    ) -> Result<(), PropError> {
        if depth > 64 || out.len() > 1_000_000 {
            return Err(PropError("JSX children exceed the traversal limit".into()));
        }
        if value.node().is_some() {
            out.push(value);
            return Ok(());
        }
        match value.kind() {
            0..=2 => {}
            5 => {
                for index in 0..value.length()?.unwrap_or(0) {
                    self.flatten(value.index(index)?, previous, out, depth + 1)?;
                }
            }
            6 => {
                let value = value.call0()?;
                self.flatten(value, previous, out, depth + 1)?;
            }
            _ => {
                let text = Value::checked(invoke(43, value.0, 0, 0, 0.0))?
                    .as_string()
                    .unwrap_or_default();
                let reuse = previous.get(out.len()).filter(|value| {
                    value.node().and_then(Self::slot).is_some_and(|slot| {
                        self.nodes
                            .borrow()
                            .get(slot)
                            .is_some_and(|n| n.tag.is_none())
                    })
                });
                let node = if let Some(old) = reuse {
                    let id = Self::id(old)?;
                    self.set_text(id, text)?;
                    old.clone()
                } else {
                    self.new_node(None, Some(text))?
                };
                out.push(node);
            }
        }
        Ok(())
    }
    fn remove_child(&self, parent: NodeId, child: NodeId) -> Result<(), PropError> {
        let parent = self.content_of(parent, child);
        let (old, queue_release) = {
            let child_slot = Self::slot(child).ok_or_else(|| PropError("released node".into()))?;
            let mut nodes = self.nodes.borrow_mut();
            let node = nodes
                .get(child_slot)
                .ok_or_else(|| PropError("released node".into()))?;
            if node.parent != Some(parent) {
                return Ok(());
            }
            let old = Self::unlink_child(&mut nodes, parent, child_slot);
            let queue_release = if let Some(node) = nodes.get_mut(child_slot) {
                node.removed = true;
                node.disposed
            } else {
                false
            };
            (old, queue_release)
        };
        if queue_release {
            self.pending_releases.borrow_mut().push(child);
        }
        self.bindings
            .ops
            .borrow_mut()
            .push(Op::Remove { parent, child });
        drop(old);
        Ok(())
    }
    /// Marks nodes created under a disposed reactive owner and queues any that
    /// were already detached via `remove_child` for synchronous release.
    fn mark_disposed(&self, ids: &Value) -> Result<(), PropError> {
        let length = ids.length()?.unwrap_or(0);
        let mut raw_ids = Vec::with_capacity(length);
        for index in 0..length {
            if let Some(id) = ids.index(index)?.as_number() {
                raw_ids.push(id as u32);
            }
        }
        let mut nodes = self.nodes.borrow_mut();
        let mut pending = self.pending_releases.borrow_mut();
        for id in raw_ids {
            let Some(slot) = Self::slot(id).filter(|&s| s > 0) else {
                continue;
            };
            let Some(node) = nodes.get_mut(slot) else {
                continue;
            };
            node.disposed = true;
            if node.removed && node.parent.is_none() {
                pending.push(id);
            }
        }
        Ok(())
    }
    /// Removes `stack` roots and any disposed descendants (plus internal scroll
    /// content containers) from `nodes`, returning released node IDs and
    /// unlinked `mounted` values for dropping outside the borrow.
    fn release_subtree(
        nodes: &mut IdTable<Node>,
        mut stack: Vec<NodeId>,
    ) -> (Vec<NodeId>, Vec<Value>) {
        let mut released = Vec::new();
        let mut detached = Vec::new();
        while let Some(id) = stack.pop() {
            let Some(slot) = Self::slot(id).filter(|&s| s > 0) else {
                continue;
            };
            let Some(node) = nodes.remove(slot) else {
                continue;
            };
            if let Some(parent_id) = node.parent {
                let prev = node.prev_sibling;
                let next = node.next_sibling;
                let parent_slot = Self::slot(parent_id);
                if let Some(prev_id) = prev {
                    if let Some(prev_slot) = Self::slot(prev_id)
                        && let Some(prev_node) = nodes.get_mut(prev_slot)
                    {
                        prev_node.next_sibling = next;
                    }
                } else if let Some(pslot) = parent_slot
                    && let Some(parent_node) = nodes.get_mut(pslot)
                {
                    parent_node.first_child = next;
                }
                if let Some(next_id) = next {
                    if let Some(next_slot) = Self::slot(next_id)
                        && let Some(next_node) = nodes.get_mut(next_slot)
                    {
                        next_node.prev_sibling = prev;
                    }
                } else if let Some(pslot) = parent_slot
                    && let Some(parent_node) = nodes.get_mut(pslot)
                {
                    parent_node.last_child = prev;
                }
            }
            if let Some(val) = node.mounted {
                detached.push(val);
            }
            released.push(id);
            let content = node.content;
            let mut cur = node.first_child;
            while let Some(child_id) = cur {
                let Some(child_slot) = Self::slot(child_id) else {
                    break;
                };
                let Some(child) = nodes.get_mut(child_slot) else {
                    break;
                };
                cur = child.next_sibling.take();
                child.prev_sibling = None;
                child.parent = None;
                if let Some(val) = child.mounted.take() {
                    detached.push(val);
                }
                if child.disposed || content == Some(child_id) {
                    stack.push(child_id);
                }
            }
        }
        (released, detached)
    }
    /// Emits `Op::Release` for detached, disposed subtrees queued during the
    /// outermost browser call and notifies JS to drop their weak table entries.
    /// Once flushed, a detached node whose creating owner/computation disposed
    /// cannot be re-inserted in a later batch (same-batch re-insertion and
    /// externally owned nodes remain valid).
    pub(super) fn is_detached_plugin_surface(&self, id: NodeId) -> bool {
        let nodes = self.nodes.borrow();
        let Some(node) = Self::slot(id).and_then(|slot| nodes.get(slot)) else {
            return false;
        };
        if node.tag != Some(Tag::PluginSurface) {
            return false;
        }
        let mut at = Some(id);
        while let Some(cur) = at {
            if cur == nsh_core::ROOT_ID {
                return false;
            }
            at = Self::slot(cur)
                .and_then(|slot| nodes.get(slot))
                .and_then(|n| n.parent);
        }
        true
    }

    pub(super) fn flush_releases(&self) {
        let candidates = std::mem::take(&mut *self.pending_releases.borrow_mut());
        if candidates.is_empty() {
            return;
        }
        let (released, detached) = {
            let mut nodes = self.nodes.borrow_mut();
            let mut roots = Vec::new();
            for id in candidates {
                let Some(slot) = Self::slot(id).filter(|&s| s > 0) else {
                    continue;
                };
                let Some(node) = nodes.get(slot) else {
                    continue;
                };
                if node.disposed && node.removed && node.parent.is_none() {
                    roots.push(id);
                }
            }
            Self::release_subtree(&mut nodes, roots)
        };
        if !released.is_empty() {
            {
                let mut ops = self.bindings.ops.borrow_mut();
                for &id in &released {
                    ops.push(Op::Release { id });
                }
            }
            for id in released {
                invoke(55, id, 0, 0, 0.0);
            }
        }
        drop(detached);
    }
    /// The running effect gives input `id` (at `slot`) its `text`, or, with
    /// none, what gave it one no longer does. Whether the input is to be sent
    /// it: one that has that text already keeps what the user typed over it,
    /// unless this run answers that ([`Self::rewrite_texts`]). In a spread the
    /// effect is a new one on each run.
    fn keep_text(&self, slot: usize, id: NodeId, text: Option<&String>) -> bool {
        let Some(reactive) = self.bindings.reactive.borrow().upgrade() else {
            return true;
        };
        let mut nodes = self.nodes.borrow_mut();
        let Some(node) = nodes.get_mut(slot) else {
            return true;
        };
        if let Some(Texts::Input {
            text: last,
            binding,
        }) = node.texts.as_deref_mut()
            && text.is_some_and(|text| *text == *last)
        {
            *binding = reactive.text_binding();
            reactive.rebound(id, *binding);
            return false;
        }
        // The text goes to the input whatever was typed: nothing is left to
        // watch for.
        reactive.edited(id, &[]);
        node.texts = text.map(|text| {
            Box::new(Texts::Input {
                text: text.clone(),
                binding: reactive.text_binding(),
            })
        });
        true
    }
    /// The running effect returns prop `name` of the Rust component on `id`
    /// (of spec `spec`).
    fn keep_prop(&self, spec: usize, id: NodeId, name: String) {
        let Some(reactive) = self.bindings.reactive.borrow().upgrade() else {
            return;
        };
        let binding = reactive.text_binding();
        let mut nodes = self.nodes.borrow_mut();
        let Some(node) = Self::slot(id).and_then(|slot| nodes.get_mut(slot)) else {
            return;
        };
        let texts = node.texts.get_or_insert_with(|| {
            Box::new(Texts::Component {
                spec,
                props: Vec::new(),
            })
        });
        if let Texts::Component { props, .. } = &mut **texts
            && !props.iter().any(|prop| prop.0 == name)
        {
            props.push((name, binding));
        }
    }
    /// The user typed into input `id`, or one in the Rust component on `id`:
    /// from here on, its own handler first, a write of what an effect of
    /// [`Texts`] reads gives the node that text again, one that changes
    /// nothing too ([`nsh_core::reactive::Graph::edited`]).
    pub(super) fn edited(&self, id: NodeId) {
        let Some(reactive) = self.bindings.reactive.borrow().upgrade() else {
            return;
        };
        let nodes = self.nodes.borrow();
        let node = Self::slot(id).and_then(|slot| nodes.get(slot));
        match node.and_then(|node| node.texts.as_deref()) {
            Some(Texts::Input { binding, .. }) => reactive.edited(id, &[*binding]),
            Some(Texts::Component { props, .. }) => {
                let bindings: Vec<_> = props.iter().map(|prop| prop.1).collect();
                reactive.edited(id, &bindings);
            }
            None => {}
        }
    }
    /// Queues the texts of the nodes [`Self::edited`] watches where what they
    /// read was written since and left them as they were, once for all the
    /// app wrote: no effect ran to send them. The core compares an input's
    /// with what was typed.
    pub(super) fn rewrite_texts(&self, modules: &Modules) -> Result<(), PropError> {
        let Some(reactive) = self.bindings.reactive.borrow().upgrade() else {
            return Ok(());
        };
        let mut result = Ok(());
        for (id, binding) in reactive.take_rewritten() {
            let nodes = self.nodes.borrow();
            let node = Self::slot(id).and_then(|slot| nodes.get(slot));
            match node.and_then(|node| node.texts.as_deref()) {
                Some(Texts::Input { text, .. }) => {
                    let prop = Prop::Value(text.clone());
                    self.bindings
                        .ops
                        .borrow_mut()
                        .push(Op::SetProp { id, prop });
                }
                Some(Texts::Component { spec, props }) => {
                    let Some((name, _)) = props.iter().find(|prop| prop.1.id == binding.id) else {
                        continue;
                    };
                    let (spec, name) = (*spec, name.clone());
                    // Converting the value can run the page's code.
                    drop(nodes);
                    let sent = modules.prop(spec, id, &name, reactive.value(binding));
                    result = result.and(sent.map(drop));
                }
                None => {}
            }
        }
        result
    }
    fn is_in_place(&self, parent: NodeId, id: NodeId, before: Option<NodeId>) -> bool {
        let Some(slot) = Self::slot(id) else {
            return false;
        };
        self.nodes
            .borrow()
            .get(slot)
            .is_some_and(|n| n.parent == Some(parent) && n.next_sibling == before)
    }
    /// Reports child JS handles solely held by non-root parent nodes.
    /// Invariant: Rust must clone (`retain`) a traced `Value` before moving it
    /// into untraced storage outside its owner node so `Values::retain`
    /// promotes its slot.
    pub(super) fn trace_edges(&self, edges: &mut Vec<(u32, u32, u32, u32)>) {
        for (_, node) in self.nodes.borrow().iter() {
            if let (Some(parent), Some(value)) = (node.parent, &node.mounted)
                && parent != 1
            {
                edges.push((2, parent, 0, value.0));
            }
        }
    }
    pub(super) fn call(&self, op: u32, args: &Args) -> Result<Value, PropError> {
        match op {
            315 => {
                let id = Self::id(args.index(0)?)?;
                let call = args.index(2)?.as_number().unwrap_or(0.0) as u32;
                // `ref.measureScrollPosition()` names what it measures.
                let command = match args.index(1)?.index(0)?.as_string().as_deref() {
                    Some("scrollPosition") => nsh_core::Command::MeasureScrollPosition { call },
                    _ => nsh_core::Command::Measure { call },
                };
                self.bindings
                    .ops
                    .borrow_mut()
                    .push(Op::Command { id, command });
                Ok(Value(0))
            }
            317 => {
                self.mark_disposed(args.index(0)?)?;
                Ok(Value(0))
            }
            318 => {
                let spec = args.index(0)?.as_number().unwrap_or(f64::NAN) as usize;
                let name = args.index(2)?.as_string().unwrap_or_default();
                self.keep_prop(spec, Self::id(args.index(1)?)?, name);
                Ok(Value(0))
            }
            316 => {
                let host = Self::id(args.index(0)?)?;
                self.bindings.ops.borrow_mut().push(Op::SetListened {
                    host,
                    listened: args.index(1)?.truthy(),
                });
                Ok(Value(0))
            }
            313 => {
                let ancestor = args.index(0)?.as_number().unwrap_or(0.0) as u32;
                let mut child = args.index(1)?.as_number().unwrap_or(0.0) as u32;
                let nodes = self.nodes.borrow();
                loop {
                    if child == ancestor {
                        return Ok(Value(3));
                    }
                    let Some(parent) = Self::slot(child)
                        .and_then(|slot| nodes.get(slot))
                        .and_then(|n| n.parent)
                    else {
                        return Ok(Value(2));
                    };
                    child = parent;
                }
            }
            314 => {
                let id = args
                    .index(0)?
                    .as_number()
                    .ok_or_else(|| PropError("invalid node ID".into()))?
                    as u32;
                let name = args
                    .index(1)?
                    .as_string()
                    .ok_or_else(|| PropError("invalid command".into()))?;
                let arg = args.index(2)?.clone();
                let tag = Self::slot(id)
                    .and_then(|slot| self.nodes.borrow().get(slot).and_then(|n| n.tag));
                let command = if name == "postMessage" && tag == Some(Tag::PluginSurface) {
                    let data = protocol::to_json(&compat::Value::new(arg))?;
                    Some(nsh_core::Command::PluginMessage(data))
                } else if name == "postBinary" {
                    if tag != Some(Tag::PluginSurface) {
                        None
                    } else {
                        let bytes = arg.read_bytes().ok_or_else(|| {
                            PropError("nsh: postBinary: expected a Uint8Array".into())
                        })?;
                        if bytes.len() > nsh_core::space_bridge::MAX_SPACE_BINARY_BYTES {
                            return Err(PropError(format!(
                                "nsh: postBinary: frame of {} bytes exceeds limit of {} bytes",
                                bytes.len(),
                                nsh_core::space_bridge::MAX_SPACE_BINARY_BYTES
                            )));
                        }
                        Some(nsh_core::Command::PluginBinary(bytes))
                    }
                } else {
                    protocol::decode_command(&name, compat::Value::new(arg))?
                };
                if let Some(command) = command {
                    self.bindings
                        .ops
                        .borrow_mut()
                        .push(Op::Command { id, command });
                }
                Ok(Value(0))
            }
            300 => {
                let name = args
                    .index(0)?
                    .as_string()
                    .ok_or_else(|| PropError("expected an element name".into()))?;
                let tag = Tag::from_name(&name).unwrap_or(Tag::View);
                self.new_node(Some(tag), None)
            }
            301 => {
                let text = args
                    .index(0)?
                    .as_string()
                    .ok_or_else(|| PropError("expected text".into()))?;
                self.new_node(None, Some(text))
            }
            302 => {
                let parent = Self::id(args.index(0)?)?;
                let child = args.index(1)?;
                let before = args.index(2)?.node();
                self.insert(parent, child.clone(), before)?;
                Ok(Value(0))
            }
            303 => {
                let id = Self::id(args.index(0)?)?;
                let name = args
                    .index(1)?
                    .as_string()
                    .ok_or_else(|| PropError("expected a prop name".into()))?;
                let value = args.index(2)?;
                let slot = Self::slot(id).ok_or_else(|| PropError("released node".into()))?;
                let tag = self
                    .nodes
                    .borrow()
                    .get(slot)
                    .ok_or_else(|| PropError("released node".into()))?
                    .tag;
                // A scroll view's content style is its content container's
                // style, as in QuickJS' renderer.
                let (id, tag, name) = match name.as_str() {
                    "contentStyle" | "contentClass" if tag == Some(Tag::Scroll) => {
                        let prop = if name == "contentStyle" {
                            "style"
                        } else {
                            "class"
                        };
                        (self.scroll_content(id)?, Some(Tag::View), prop)
                    }
                    other => (id, tag, other),
                };
                let mut warnings = protocol::Warnings::deferred();
                let decoded = protocol::decode_prop(
                    id,
                    tag,
                    name,
                    compat::Value::new(value.clone()),
                    &mut warnings,
                )?;
                self.warnings.borrow_mut().merge(warnings);
                if let Some(op) = decoded {
                    let sent = if tag == Some(Tag::Input)
                        && let Op::SetProp {
                            prop: Prop::Value(text),
                            ..
                        } = &op
                    {
                        self.keep_text(slot, id, args.index(3)?.truthy().then_some(text))
                    } else {
                        true
                    };
                    if sent {
                        self.bindings.ops.borrow_mut().push(op);
                    }
                }
                Ok(Value(0))
            }
            304 => {
                let id = Self::id(args.index(0)?)?;
                let text = args
                    .index(1)?
                    .as_string()
                    .ok_or_else(|| PropError("expected text".into()))?;
                self.set_text(id, text)?;
                Ok(Value(0))
            }
            305 | 309 => {
                let id = Self::id(args.index(0)?)?;
                let name = args
                    .index(1)?
                    .as_string()
                    .ok_or_else(|| PropError("expected event name".into()))?;
                let event = if op == 309 {
                    EventKind::from_prop(&name)
                } else {
                    EventKind::from_handler(&name)
                };
                // An `on*` name NSH does not know (a typo, `onDoubleClick`
                // carried over from the DOM) is reported and skipped, as
                // QuickJS' renderer does, instead of failing the mount.
                let Some(event) = event else {
                    self.warnings
                        .borrow_mut()
                        .warn(format!("unsupported prop `{name}`"));
                    return Ok(Value(0));
                };
                self.bindings.ops.borrow_mut().push(Op::Listen {
                    id,
                    event,
                    enabled: args.index(2)?.truthy(),
                });
                Ok(Value(0))
            }
            308 => {
                let parent = Self::id(args.index(0)?)?;
                let value = args.index(1)?;
                let old = args.index(2)?;
                let before = args.index(3)?.node();
                let previous = (0..old.length()?.unwrap_or(0))
                    .map(|index| old.index(index))
                    .collect::<Result<Vec<_>, _>>()?;
                let mut next = Vec::new();
                self.flatten(value.clone(), &previous, &mut next, 0)?;
                let next_ids = next.iter().map(Self::id).collect::<Result<Vec<_>, _>>()?;
                let prev_ids = previous
                    .iter()
                    .map(Self::id)
                    .collect::<Result<Vec<_>, _>>()?;
                if prev_ids == next_ids {
                    // Common case on keyed list refreshes: verify all nodes are
                    // already mounted under `parent` in order before `before`.
                    let all_in_place = {
                        let nodes = self.nodes.borrow();
                        let content = Self::slot(parent)
                            .and_then(|s| nodes.get(s))
                            .and_then(|n| n.content);
                        let mut anchor = before;
                        let mut ok = true;
                        for &id in next_ids.iter().rev() {
                            let target = match content {
                                Some(c) if c != id => c,
                                _ => parent,
                            };
                            let Some(slot) = Self::slot(id) else {
                                ok = false;
                                break;
                            };
                            if !nodes.get(slot).is_some_and(|n| {
                                n.parent == Some(target) && n.next_sibling == anchor
                            }) {
                                ok = false;
                                break;
                            }
                            anchor = Some(id);
                        }
                        ok
                    };
                    if all_in_place {
                        return Value::array(next);
                    }
                }
                if !prev_ids.is_empty() {
                    if next_ids.len() <= 8 {
                        for prev_id in prev_ids {
                            if !next_ids.contains(&prev_id) {
                                self.remove_child(parent, prev_id)?;
                            }
                        }
                    } else {
                        let next_set: std::collections::HashSet<_> =
                            next_ids.iter().copied().collect();
                        for prev_id in prev_ids {
                            if !next_set.contains(&prev_id) {
                                self.remove_child(parent, prev_id)?;
                            }
                        }
                    }
                }
                let mut anchor = before;
                for (child, &id) in next.iter().zip(next_ids.iter()).rev() {
                    let target = self.content_of(parent, id);
                    if !self.is_in_place(target, id, anchor) {
                        self.insert_at(target, child.clone(), id, anchor)?;
                    }
                    anchor = Some(id);
                }
                Value::array(next)
            }
            306 => {
                let parent = Self::id(args.index(0)?)?;
                let child = Self::id(args.index(1)?)?;
                self.remove_child(parent, child)?;
                Ok(Value(0))
            }
            307 => {
                let id = args.index(0)?.as_number().unwrap_or(0.0) as u32;
                let (released, detached) = {
                    let mut nodes = self.nodes.borrow_mut();
                    Self::release_subtree(&mut nodes, vec![id])
                };
                if !released.is_empty() {
                    {
                        let mut ops = self.bindings.ops.borrow_mut();
                        for &rid in &released {
                            ops.push(Op::Release { id: rid });
                        }
                    }
                    for &rid in &released {
                        if rid != id {
                            invoke(55, rid, 0, 0, 0.0);
                        }
                    }
                }
                drop(detached);
                Ok(Value(0))
            }
            _ => Err(PropError("unknown DOM operation".into())),
        }
    }
}
