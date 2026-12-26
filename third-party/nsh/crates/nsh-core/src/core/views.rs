//! Components that run once ([`crate::element::Component::view`]) in the core:
//! their views are mounted with bindings, and what changes later arrives as
//! patches.
//!
//! The view is expanded once, under the component's owner; an element's
//! bound parts (a text, props or a style given as a signal or a closure)
//! become render effects. Each run of one queues a patch with the part's
//! new value; the core applies it against what it applied last (field by
//! field), so a change sends only what changed.
//! A region ([`crate::element::dynamic`], `If`, `Each`) is an effect queueing its
//! new elements; the core reconciles that region's nodes alone, in place
//! among its parent's other children. Reused nodes are diffed against the
//! latest values their bindings applied, including when replaced by static
//! elements. Patches and the events components emit are taken at the start
//! of each commit round, until none is left.

use std::{cell::RefCell, rc::Rc};

use rustc_hash::FxHashMap;

use super::{
    Core, NO_KEY,
    components::{Classes, Expanded, Instance, NewChild, Part, Placement},
};
use crate::{
    NodeId, Op, Prop, Tag, TextEngine,
    element::{
        Attrs, BoundListConfig, ElNode, JsEvent, ListConfig, Owner, SharedString, StyleRefinement,
        builder::BoundAttrs,
        flow::{PlaceholderReplacement, Region, RegionElement, ReplacePlaceholders},
        reactive::{Node, computed, render_effect},
    },
};

/// A change a binding of a view queued.
pub(super) enum Patch {
    /// A text's new content.
    Text {
        host: NodeId,
        id: NodeId,
        text: SharedString,
    },
    /// An element's props, the bound ones read again.
    Attrs {
        host: NodeId,
        id: NodeId,
        attrs: Box<Attrs>,
    },
    /// An element's style, the bound parts read again.
    Style {
        host: NodeId,
        id: NodeId,
        style: StyleRefinement,
    },
    /// A region's new elements; for a `when` or a `catch_error`, the
    /// branch they are of.
    Region {
        region: u32,
        elements: Vec<RegionElement>,
        branch: Option<bool>,
    },
    /// Materialized rows of an `each` replacing their placeholders in place.
    Placeholders {
        region: u32,
        replacements: Vec<PlaceholderReplacement>,
    },
    /// A list's layout, its bound parts read again.
    Layout {
        list: NodeId,
        binding: Owner,
        config: ListConfig,
    },
    /// The styles a view gives a nested component (its host), the bound
    /// parts read again.
    Nested {
        host: NodeId,
        style: StyleRefinement,
    },
    /// The attributes a view gives a nested component (its host) besides
    /// styles, the bound parts read again.
    NestedAttrs { host: NodeId, attrs: Box<Attrs> },
    /// A list's rows, its bound count or keys read again.
    Rows {
        list: NodeId,
        binding: Owner,
        count: u32,
        keys: Option<Rc<[u64]>>,
        /// The binding's diff from the keys it read before (`None`: the
        /// same rows), so the list does not compute it again.
        diff: Option<RowsDiff>,
    },
}

/// A diff a list's binding already made: from keys `from` (or `None` for a
/// sparse indexed diff built without a full key slice) to the keys of its
/// [`Patch::Rows`].
pub(super) struct RowsDiff {
    pub from: Option<Rc<[u64]>>,
    pub diff: Option<Rc<crate::list_diff::ListDiff>>,
}

/// The queue the bindings of views push to.
pub(super) type Patches = Rc<RefCell<Vec<Patch>>>;

/// Deterministic work counts for the dependency's reconciliation probes.
#[cfg(test)]
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct CleanupWork {
    pub(super) regions: usize,
    pub(super) scans: usize,
    pub(super) entries: usize,
}

/// What was last applied to a node with bindings.
pub(super) struct BoundNode {
    pub(super) attrs: Attrs,
    pub(super) style: StyleRefinement,
    pub(super) classes: Classes,
    /// Its text's content and raw text node.
    pub(super) text: Option<(SharedString, NodeId)>,
    /// The computation of an input's bound text ([`BoundAttrs::Value`]).
    pub(super) value: Option<Node>,
}

/// A region of a parent's children.
pub(super) struct RegionState {
    pub(super) host: NodeId,
    parent: NodeId,
    /// What its nodes go before.
    anchor: Anchor,
    /// Its elements, as applied.
    pub(super) children: Vec<Expanded>,
    /// Cached offset from a child's index in `children` to its index in
    /// `parent`'s child list (`O(1)` hint for in-place placeholder replacement).
    parent_offset: usize,
    /// Lazy index of placeholder keys -> index in `children`, populated only
    /// if a direct hint lookup misses (e.g. after 0- or multi-element rows).
    placeholder_index: Option<Box<FxHashMap<SharedString, usize>>>,
    /// The slot whose fill it is part of, in content of the nested
    /// component `parent`.
    pub(super) fill: Option<&'static str>,
    /// The branch of a `when` or a `catch_error` its elements are of, as
    /// applied.
    branch: Option<bool>,
}

impl RegionState {
    /// Locates placeholder `key` in `self.children` in O(1), checking `hint`
    /// first and building `self.placeholder_index` lazily only on a miss.
    fn find_placeholder(&mut self, key: &SharedString, hint: usize) -> Option<usize> {
        if self
            .children
            .get(hint)
            .is_some_and(|e| e.key.as_ref() == Some(key))
        {
            return Some(hint);
        }
        let index = self.placeholder_index.get_or_insert_with(|| {
            let mut map = FxHashMap::default();
            for (i, e) in self.children.iter().enumerate() {
                if let Some(k) = e.key.as_ref()
                    && k.as_bytes().first() == Some(&1)
                    && k.as_bytes().last() == Some(&b'p')
                {
                    map.insert(k.clone(), i);
                }
            }
            Box::new(map)
        });
        index.get(key).copied().filter(|&at| {
            self.children
                .get(at)
                .is_some_and(|e| e.key.as_ref() == Some(key))
        })
    }
}

/// What a region's nodes (or a host's JS children) go before in their
/// parent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Anchor {
    /// The end.
    End,
    Node(NodeId),
    /// The next region's first node, or what it goes before.
    Region(u32),
}

/// The bound parts of an element, taken off it before its static parts are
/// applied.
pub(super) struct Bound {
    text: Option<Rc<dyn Fn() -> SharedString>>,
    attrs: Vec<BoundAttrs>,
    /// The style with its bound parts (none when it has none).
    style: Option<StyleRefinement>,
    /// A list's layout: its static part and its bound parts.
    list: (ListConfig, Vec<BoundListConfig>),
}

impl Bound {
    /// The bound parts of `el`, if it has any (they leave it: what remains
    /// is static).
    pub(super) fn take(el: &mut ElNode) -> Option<Self> {
        if !el.is_bound() {
            return None;
        }
        Some(Self {
            text: el.bound_text.take(),
            attrs: std::mem::take(&mut el.bound_attrs),
            style: el.style.is_bound().then(|| {
                let full = std::mem::take(&mut el.style);
                el.style = full.static_part();
                full
            }),
            list: (
                el.list_config().copied().unwrap_or_default(),
                std::mem::take(&mut el.bound_list),
            ),
        })
    }
}

/// A binding's runs: the first one's value, or a patch for each later one.
///
/// A render effect runs as it is made, so its first value is read while
/// the node is being made and applied with its static parts, once; only what
/// changes later goes through the patch queue.
struct Runs<T> {
    first: Rc<RefCell<Option<T>>>,
    started: std::cell::Cell<bool>,
}

impl<T> Runs<T> {
    fn new() -> (Self, Rc<RefCell<Option<T>>>) {
        let first = Rc::new(RefCell::new(None));
        (
            Self {
                first: first.clone(),
                started: std::cell::Cell::new(false),
            },
            first,
        )
    }

    /// The value of a run: kept if it is the first, else `patch`ed.
    fn run(&self, value: T, patch: impl FnOnce(T)) {
        if self.started.replace(true) {
            patch(value);
        } else {
            *self.first.borrow_mut() = Some(value);
        }
    }
}

impl<M: TextEngine> Core<M> {
    /// Binds the bound parts of node `id` (of `host`'s view) under the
    /// current owner and puts what they read now into `el`, whose parts are
    /// then applied together; their later runs queue patches against what
    /// [`Self::keep_bound`] records. The computation of an input's text, if
    /// it is bound.
    pub(super) fn bind_parts(
        &mut self,
        host: NodeId,
        id: NodeId,
        bound: Bound,
        el: &mut ElNode,
    ) -> Option<Node> {
        let patches = self.components.patches.clone();
        let mut value = None;
        if let Some(text) = bound.text {
            let patches = patches.clone();
            let (runs, first) = Runs::new();
            render_effect(move || {
                runs.run(text(), |text| {
                    patches.borrow_mut().push(Patch::Text { host, id, text });
                });
            });
            if let Some(text) = first.take() {
                el.text = Some(text);
            }
        }
        if !bound.attrs.is_empty() {
            let base = el.attrs.clone();
            let mut parts = bound.attrs;
            for part in &mut parts {
                if let BoundAttrs::Value(text) = part {
                    let text = text.clone();
                    let text = computed(move || text());
                    value = Some(text.node());
                    *part = BoundAttrs::Value(Rc::new(move || text.get()));
                }
            }
            let patches = patches.clone();
            let (runs, first) = Runs::new();
            render_effect(move || {
                let mut attrs = base.clone();
                for part in &parts {
                    part.apply(&mut attrs);
                }
                runs.run(attrs, |attrs| {
                    patches.borrow_mut().push(Patch::Attrs {
                        host,
                        id,
                        attrs: Box::new(attrs),
                    });
                });
            });
            if let Some(attrs) = first.take() {
                el.attrs = attrs;
            }
        }
        if let Some(style) = bound.style {
            let (runs, first) = Runs::new();
            render_effect(move || {
                runs.run(style.resolved(), |style| {
                    patches.borrow_mut().push(Patch::Style { host, id, style });
                });
            });
            if let Some(style) = first.take() {
                el.style = style;
            }
        }
        let (base, parts) = bound.list;
        if !parts.is_empty() {
            let config = self.bind_list_layout(id, base, parts);
            if let Some(c) = el.list_config() {
                *c = config;
            }
        }
        value
    }

    /// Records what was applied to node `id` of a view with bindings (its
    /// parts with the bindings' first values): what their patches apply
    /// against.
    pub(super) fn keep_bound(
        inst: &mut Instance,
        id: NodeId,
        attrs: &Attrs,
        style: &StyleRefinement,
        classes: Classes,
        text: Option<(SharedString, NodeId)>,
        value: Option<Node>,
    ) {
        inst.bound.insert(
            id,
            Box::new(BoundNode {
                attrs: attrs.clone(),
                style: style.clone(),
                classes,
                text,
                value,
            }),
        );
    }

    /// The user typed into input `id`: when a Rust view binds its text, a
    /// write to what the text depends on puts it back, one that changes
    /// nothing too ([`crate::reactive::Graph::edited`]).
    pub(super) fn typed_over(&mut self, id: NodeId) {
        let Some(host) = self.host_of(id) else {
            return;
        };
        // A host's node is its view's root, which its bindings name as the
        // host they are of.
        let id = if self.is_host(id) { host } else { id };
        let value = self
            .components
            .instances
            .get(&host)
            .and_then(|inst| inst.bound.get(&id))
            .and_then(|node| node.value);
        let Some(value) = value else {
            return;
        };
        self.components.runtime.edited(value, id);
        // What the text depends on may be a prop of the component JS placed,
        // the outermost around the input: only JS knows what it is written.
        let mut host = host;
        while let Some(&above) = self.components.owners.get(&host) {
            host = above;
        }
        let given = self
            .components
            .instances
            .get(&host)
            .is_some_and(|inst| inst.js_props);
        if given && self.components.runtime.is_listened(host) {
            self.events.push(JsEvent::Typed { host });
        }
    }

    /// Binds the styles a view gives nested component `host` under the
    /// current owner: the styles now, to apply; later changes are patches.
    pub(super) fn bind_nested_style(
        &mut self,
        host: NodeId,
        style: StyleRefinement,
    ) -> StyleRefinement {
        let patches = self.components.patches.clone();
        let (runs, first) = Runs::new();
        render_effect(move || {
            runs.run(style.resolved(), |style| {
                patches.borrow_mut().push(Patch::Nested { host, style });
            });
        });
        first.take().unwrap_or_default()
    }

    /// Binds the attributes a view gives nested component `host` (`base`
    /// with the bound `parts`) under the current owner: them now; later
    /// changes are patches.
    pub(super) fn bind_nested_attrs(
        &mut self,
        host: NodeId,
        base: Attrs,
        parts: Vec<crate::element::builder::BoundAttrs>,
    ) -> Attrs {
        let patches = self.components.patches.clone();
        let (runs, first) = Runs::new();
        let resolve = base.clone();
        render_effect(move || {
            let mut attrs = resolve.clone();
            for part in &parts {
                part.apply(&mut attrs);
            }
            runs.run(attrs, |attrs| {
                patches.borrow_mut().push(Patch::NestedAttrs {
                    host,
                    attrs: Box::new(attrs),
                });
            });
        });
        first.take().unwrap_or(base)
    }

    /// Binds the bound parts of list `list`'s layout over `base` under the
    /// current owner: the layout now, to apply; later changes are patches.
    pub(super) fn bind_list_layout(
        &mut self,
        list: NodeId,
        base: ListConfig,
        parts: Vec<BoundListConfig>,
    ) -> ListConfig {
        let patches = self.components.patches.clone();
        let (runs, first) = Runs::new();
        render_effect(move || {
            let mut config = base;
            for part in &parts {
                part(&mut config);
            }
            runs.run(config, |config| {
                patches.borrow_mut().push(Patch::Layout {
                    list,
                    binding: Owner::current(),
                    config,
                });
            });
        });
        let config = first.take().unwrap_or(base);
        self.components.list_layouts.insert(list, config);
        config
    }

    /// Makes region `region` of `host`'s view in `parent` a binding under
    /// the current owner; returns its id (its nodes come with its first
    /// patch).
    pub(super) fn bind_region(
        &mut self,
        host: NodeId,
        parent: NodeId,
        region: Region,
        inst: &mut Instance,
    ) -> u32 {
        let id = self.components.next_region;
        self.components.next_region += 1;
        inst.regions.insert(id);
        self.components.regions.insert(
            id,
            RegionState {
                host,
                parent,
                anchor: Anchor::End,
                children: Vec::new(),
                parent_offset: 0,
                placeholder_index: None,
                fill: self
                    .components
                    .filling
                    .filter(|&(nested, _)| nested == parent)
                    .map(|(_, name)| name),
                branch: None,
            },
        );
        // Lazy only where culling makes the rows as they come near: a
        // column of rows elsewhere is made whole anyway.
        let lazy = self.culls_content
            && (self.components.in_scroll > 0
                || [parent, host]
                    .into_iter()
                    .any(|id| self.key(id).is_ok_and(|key| self.cull_scope(key).is_some())));
        let replace = (lazy && matches!(region, Region::Each(_))).then(|| {
            let patches = self.components.patches.clone();
            Rc::new(move |replacements| {
                patches.borrow_mut().push(Patch::Placeholders {
                    region: id,
                    replacements,
                });
            }) as ReplacePlaceholders
        });
        let patches = self.components.patches.clone();
        region.bind(
            Rc::new(move |elements, branch| {
                patches.borrow_mut().push(Patch::Region {
                    region: id,
                    elements,
                    branch,
                });
            }),
            replace,
        );
        id
    }

    /// Sets what region `region`'s nodes go before.
    pub(super) fn set_region_anchor(&mut self, region: u32, anchor: Anchor) {
        if let Some(state) = self.components.regions.get_mut(&region) {
            state.anchor = anchor;
        }
    }

    /// The nodes of region `region` now, in order.
    pub(super) fn region_nodes(&self, region: u32) -> Vec<NodeId> {
        self.components
            .regions
            .get(&region)
            .map(|state| state.children.iter().flat_map(|e| self.placed(e)).collect())
            .unwrap_or_default()
    }

    /// The nodes an expanded element puts in its parent (a region its own).
    pub(super) fn placed(&self, e: &Expanded) -> Vec<NodeId> {
        match e.part {
            Part::Region(region) => self.region_nodes(region),
            Part::Fill(_) => e.children.iter().flat_map(|c| self.placed(c)).collect(),
            // Shown by a nested component's root, not put in a parent.
            Part::Filled(_) | Part::Tooltip => Vec::new(),
            _ => vec![e.id],
        }
    }

    /// The first node region `region` puts in its parent now, if any,
    /// without collecting the others ([`Self::region_nodes`]).
    fn first_node(&self, region: u32) -> Option<NodeId> {
        let state = self.components.regions.get(&region)?;
        // (Its host's JS children and fills: known but while its view is
        // reconciled, when its instance is out of the instances.)
        let inst = self.components.instances.get(&state.host).map(|i| &**i);
        state.children.iter().find_map(|e| self.node_of(e, inst))
    }

    /// The node an element of `inst`'s view puts first in its parent now.
    fn node_of(&self, e: &Expanded, inst: Option<&Instance>) -> Option<NodeId> {
        match e.part {
            Part::Children => inst?.js_children.first().copied(),
            Part::Filled(name) => self
                .fill_of(inst?, name)
                .and_then(|f| self.fill_nodes(f).first().copied()),
            Part::Region(region) => self.first_node(region),
            // A slot's: placed by the nested view where it places it.
            Part::Fill(_) | Part::Tooltip => None,
            _ => (e.id != 0).then_some(e.id),
        }
    }

    /// What follows the elements before `elements` (some of `inst`'s view,
    /// all in one parent): the first node among them, the first region
    /// (empty now, it may fill), or `end` past them all (what follows the
    /// region they are, or the end).
    pub(super) fn anchor_after(
        &self,
        elements: &[Expanded],
        inst: &Instance,
        end: Anchor,
    ) -> Anchor {
        elements
            .iter()
            .find_map(|e| match e.part {
                Part::Region(region) => Some(Anchor::Region(region)),
                _ => self.node_of(e, Some(inst)).map(Anchor::Node),
            })
            .unwrap_or(end)
    }

    /// Anchors each region among `out` (`inst`'s view's children, or a
    /// region's) to what follows it: past `out`'s end, `end` (a region in
    /// a region resolves to what follows the outer one, as its nodes do).
    pub(super) fn set_region_anchors(&mut self, out: &[Expanded], inst: &Instance, end: Anchor) {
        for (i, e) in out.iter().enumerate() {
            if let Part::Region(region) = e.part {
                let anchor = self.anchor_after(&out[i + 1..], inst, end);
                self.set_region_anchor(region, anchor);
            }
        }
    }

    /// The node a region's nodes go before (`None`: the end).
    pub(super) fn anchor_node(&self, anchor: Anchor) -> Option<NodeId> {
        let mut anchor = anchor;
        loop {
            match anchor {
                Anchor::End => return None,
                Anchor::Node(id) => return Some(id),
                Anchor::Region(region) => {
                    if let Some(first) = self.first_node(region) {
                        return Some(first);
                    }
                    anchor = self.components.regions.get(&region)?.anchor;
                }
            }
        }
    }

    /// Applies what the views' bindings queued and routes the events their
    /// components emitted, until nothing is left. Whether anything was.
    pub(super) fn drain_views(&mut self) -> bool {
        // `render_dirty` can release static children of recycled cells
        // between drain rounds, without reconciling a region at all.
        self.forget_released_hosts();
        let mut any = false;
        loop {
            any |= self.flush_js_children();
            // The insets components read, as their screens have them now.
            for host in self.components.runtime.inset_hosts() {
                let insets = self.insets_of(host);
                self.components.runtime.set_insets(host, insets);
            }
            let emits = self.components.runtime.take_emits();
            let patches = std::mem::take(&mut *self.components.patches.borrow_mut());
            let rewritten = self.components.runtime.take_rewritten();
            if emits.is_empty() && patches.is_empty() && rewritten.is_empty() {
                return any;
            }
            any = true;
            for (host, event) in emits {
                self.route_emit(host, event);
            }
            let superseded = superseded_region_patches(&patches);
            for (i, patch) in patches.into_iter().enumerate() {
                if superseded.contains(&i) {
                    continue;
                }
                self.apply_patch(patch);
            }
            // The binding's patches found the text as they gave it before
            // and sent nothing; the core compares it with what was typed.
            for (id, text) in rewritten {
                let prop = Prop::Value(text);
                let _ = self.apply_op(Op::SetProp { id, prop });
            }
            // No event or next round of bindings can observe the released
            // records. Clean each affected host once, after all regions in
            // this batch have reconciled and put their instances back.
            self.forget_released_hosts();
        }
    }

    fn apply_patch(&mut self, patch: Patch) {
        // A preceding region in this batch may have released the node.
        // Keep its already queued bindings from changing a former slot's
        // JS node while host cleanup waits for this batch's boundary.
        if let Patch::Text { host, id, .. }
        | Patch::Attrs { host, id, .. }
        | Patch::Style { host, id, .. } = &patch
            && self.components.released_hosts.contains_key(host)
            && !self.keeps_view_node(*host, *id)
        {
            return;
        }
        match patch {
            Patch::Region {
                region,
                elements,
                branch,
            } => self.reconcile_region(region, elements, branch),
            Patch::Placeholders {
                region,
                replacements,
            } => self.replace_row_placeholders(region, replacements),
            Patch::Rows {
                list,
                binding,
                count,
                keys,
                diff,
            } => {
                // The list node can outlive the binding that queued these rows.
                if binding.is_live() {
                    self.set_list_rows(list, count, keys, diff);
                }
            }
            Patch::NestedAttrs { host, attrs } => {
                if self.is_host(host) {
                    self.set_given(host, *attrs);
                }
            }
            Patch::Nested { host, style } => {
                if self.is_host(host) {
                    let user = (!style.is_empty()).then(|| self.components.lowered(&style));
                    self.set_user(host, user);
                }
            }
            Patch::Layout {
                list,
                binding,
                config,
            } => {
                if !binding.is_live() {
                    return;
                }
                let Some(old) = self.components.list_layouts.get_mut(&list) else {
                    return;
                };
                let old = std::mem::replace(old, config);
                let mut props = Vec::new();
                config.changes(&old, &mut props);
                for prop in props {
                    let _ = self.apply_op(Op::SetProp { id: list, prop });
                }
            }
            Patch::Text { host, id, text } => {
                let Some(inst) = self.components.instances.get_mut(&host) else {
                    return;
                };
                let Some(node) = inst.bound.get_mut(&id) else {
                    return;
                };
                match &mut node.text {
                    Some((old, raw)) if *old != text => {
                        let raw = *raw;
                        *old = text.clone();
                        let _ = self.apply_op(Op::SetText {
                            id: raw,
                            text: text.as_str().to_owned(),
                        });
                    }
                    _ => {}
                }
            }
            Patch::Attrs { host, id, attrs } => {
                // The root: what the views and components above give it
                // goes after its own.
                let cx = if id == host {
                    self.root_context_of(host)
                } else {
                    None
                };
                let Some(inst) = self.components.instances.get_mut(&host) else {
                    return;
                };
                let app = match &cx {
                    Some(cx) if cx.combined => cx.app.clone(),
                    Some(_) => inst.app_style.clone(),
                    None => None,
                };
                let Some(node) = inst.bound.get_mut(&id) else {
                    return;
                };
                let attrs = *attrs;
                let old = std::mem::replace(&mut node.attrs, attrs.clone());
                // The app's classes changed: the styles go again.
                let restyle = (attrs.class != old.class).then(|| {
                    (
                        node.style.clone(),
                        node.classes.clone(),
                        attrs.class.clone(),
                    )
                });
                let (attrs, old) = match &cx {
                    Some(cx) => {
                        let mut old = old;
                        old.set_insets(inst.root_insets_applied);
                        let old = super::components::with_host(old, &inst.root_host_applied);
                        let attrs = cx.over(attrs);
                        inst.root_insets_applied = attrs.insets();
                        inst.root_host_applied = cx.host.clone();
                        (attrs, old)
                    }
                    None => (attrs, old),
                };
                if self.components.slot_hosts.get(&id) == Some(&host)
                    || self.components.fill_holders.contains(&id)
                {
                    // An app's slot, or a node around a fill: what is not a
                    // style goes to its target (`super::slots`).
                    self.apply_slot_attrs(id, host, &attrs, &old, None);
                } else if !self.apply_target_attrs(id, &attrs, &old, app.as_ref()) {
                    self.apply_attrs_over(id, &attrs, &old, app.as_ref());
                }
                if let Some((style, classes, class)) = restyle {
                    let outer = cx.and_then(|cx| cx.user);
                    let classes =
                        self.apply_el_styles(id, &style, &style, classes, class.as_ref(), outer);
                    if let Some(node) = self
                        .components
                        .instances
                        .get_mut(&host)
                        .and_then(|i| i.bound.get_mut(&id))
                    {
                        node.classes = classes;
                    }
                }
            }
            Patch::Style { host, id, style } => {
                let user = if id == host {
                    self.root_context_of(host).and_then(|cx| cx.user)
                } else {
                    None
                };
                let Some(inst) = self.components.instances.get_mut(&host) else {
                    return;
                };
                let Some(node) = inst.bound.get_mut(&id) else {
                    return;
                };
                let old_style = std::mem::replace(&mut node.style, style.clone());
                let old_classes = node.classes.clone();
                let class = node.attrs.class.clone();
                self.restyling_bound = true;
                let classes =
                    self.apply_el_styles(id, &style, &old_style, old_classes, class.as_ref(), user);
                self.restyling_bound = false;
                if let Some(node) = self
                    .components
                    .instances
                    .get_mut(&host)
                    .and_then(|i| i.bound.get_mut(&id))
                {
                    node.classes = classes;
                }
            }
        }
    }

    /// Region `region`'s new elements, matched with the old ones as an
    /// element's children are (kept rows stay as they are; each element is
    /// applied under its owner), then put in place among the parent's other
    /// children, before the region's anchor. `branch`: the branch of a
    /// `when` or a `catch_error` they are of; another than the one shown is
    /// a flip, across which a view showing with a shared element key is not
    /// taken over ([`Self::match_child`]).
    fn reconcile_region(
        &mut self,
        region: u32,
        elements: Vec<RegionElement>,
        branch: Option<bool>,
    ) {
        let Some(state) = self.components.regions.remove(&region) else {
            return;
        };
        let host = state.host;
        let Some(mut inst) = self.components.instances.remove(&host) else {
            return;
        };
        let parent = state.parent;
        // The JS children were placed by this region: placed again below.
        let old_place = inst.children_at;
        if state.children.iter().any(|e| e.part == Part::Children) {
            inst.children_at = Placement::None;
        }
        // Rows kept where they were update through their item bindings:
        // matching would only move these elements into the output
        // unchanged, as it does first of all for the elements a run starts
        // with. A list mostly changes at its end, so only what follows
        // them is matched.
        let stay = elements
            .iter()
            .zip(&state.children)
            .take_while(|(element, previous)| {
                matches!(element, RegionElement::Kept { key, .. } if previous.key.as_ref() == Some(key))
            })
            .count();
        let mut children = state.children;
        let (mut out, placeholder) = if stay == children.len() && stay == elements.len() {
            (children, None)
        } else {
            // What a run made goes with it unapplied once a later run
            // replaced it or its row went.
            let new = elements
                .into_iter()
                .skip(stay)
                .filter(RegionElement::applies)
                .map(|element| match element {
                    RegionElement::Made { owner, element } => NewChild::Made(Some(owner), *element),
                    RegionElement::Kept { key, .. } => NewChild::Kept(key),
                })
                .collect();
            // A `when` (or a `catch_error`) flipping, while a shared
            // element's move can have an end: some view shows with a key,
            // or one was taken out in this commit. The old end may already
            // be gone when the flip is matched (a card in another region
            // released first, as a list's card opens as a detail); its new
            // end, made anew, still pairs with it, so it must take over no
            // other view either. Otherwise no old view carries a key and a
            // new keyed one has nothing to move from: they all match as
            // before.
            let flip = branch.is_some()
                && state.branch.is_some()
                && branch != state.branch
                && self.has_shared_ends();
            let flipping = std::mem::replace(&mut self.components.flipping, flip);
            let matched = if stay == 0 {
                self.match_children(parent, children, new, host, &mut inst)
            } else {
                let old = children.split_off(stay);
                let (rest, placeholder) = self.match_children(parent, old, new, host, &mut inst);
                children.extend(rest);
                (children, placeholder.map(|at| at + stay))
            };
            self.components.flipping = flipping;
            matched
        };
        #[cfg(test)]
        {
            self.components.cleanup_work.regions += 1;
        }
        // The JS children's place went with what the region released.
        let gone = match inst.children_at {
            Placement::At(at, _) => at != host && !self.components.owners.contains_key(&at),
            Placement::Nested(nested, _) => !self.is_host(nested),
            _ => false,
        };
        if gone {
            inst.children_at = Placement::None;
        }
        // A nested component's content joins it as JS children do.
        let nested = parent != host && self.is_host(parent);
        let place = |after| {
            if nested {
                Placement::Nested(parent, after)
            } else {
                Placement::At(parent, after)
            }
        };
        // What it holds resolves past its end to what follows it: its
        // regions, the JS children, what fills a slot.
        self.set_region_anchors(&out, &inst, state.anchor);
        if let Some(at) = placeholder {
            let at_place = place(self.anchor_after(&out[at + 1..], &inst, state.anchor));
            self.place_children(&mut out, at, &mut inst, at_place);
        }
        self.place_filled(&mut out, &mut inst, state.anchor, place);
        // In place: from the last, each before the next, from the anchor.
        let mut nodes: Vec<NodeId> = Vec::with_capacity(out.len());
        for e in &out {
            match e.part {
                Part::Children => inst.js_children.extend_into(&mut nodes),
                Part::Filled(name) => {
                    if let Some(fill) = self.fill_of(&inst, name) {
                        nodes.extend(self.fill_nodes(fill));
                    }
                }
                Part::Region(_) | Part::Fill(_) => nodes.extend(self.placed(e)),
                // (As `placed` has it, without a list of its own for each.)
                _ => nodes.push(e.id),
            }
        }
        self.children_placed(host, &mut inst, old_place);
        self.components.instances.insert(host, inst);
        self.components.regions.insert(
            region,
            RegionState {
                host,
                parent,
                anchor: state.anchor,
                children: out,
                parent_offset: state.parent_offset,
                placeholder_index: None,
                fill: state.fill,
                branch,
            },
        );
        // Part of what fills a nested component's slot: it goes where the
        // nested view places the slot, whose prop follows; what fills this
        // view's own slots and it passes on goes there too.
        if let Some(name) = state.fill {
            if let Some(mut inst) = self.components.instances.remove(&host) {
                self.note_passed(parent, name, host, &mut inst);
                self.components.instances.insert(host, inst);
            }
            self.refill(parent, name);
            return;
        }
        // (Resolved with the host's instance back: a region after this one
        // may hold its JS children.)
        let mut before = self.anchor_node(state.anchor);
        if nested {
            self.place_in_nested(parent, &nodes, before);
            return;
        }
        let parent_key = self.key(parent).ok();
        if let Some(key) = parent_key {
            self.flush_detached_node(key);
        }
        // Where `before` is among the parent's children (their end for
        // `None`), when known.
        let mut next = parent_key.and_then(|key| {
            let children = &self.nodes[key as usize].children;
            match before {
                Some(id) => self
                    .key(id)
                    .ok()
                    .and_then(|anchor| super::position_from_ends(children, &anchor))
                    .map(|(at, _)| at),
                None => Some(children.len()),
            }
        });
        // Already contiguous before the anchor: every precedes check below
        // would succeed, so no child needs to move.
        if let (Some(key), Some(end)) = (parent_key, next)
            && end.checked_sub(nodes.len()).is_some_and(|start| {
                self.nodes[key as usize].children[start..end]
                    .iter()
                    .zip(&nodes)
                    .all(|(&child, &id)| self.nodes[child as usize].id == id)
            })
        {
            return;
        }
        // All of them new (a region's first rows, an `each` mounted): each
        // goes right before the anchor, in order. Placed from the last, each
        // would go before the one placed last and move every node placed
        // so far: n rows moved n²/2 children.
        if nodes.iter().all(|&id| {
            self.key(id)
                .is_ok_and(|k| self.nodes[k as usize].parent == NO_KEY)
        }) {
            if let Some(start) = next
                && let Some(state) = self.components.regions.get_mut(&region)
            {
                state.parent_offset = start;
            }
            for &child in &nodes {
                let _ = self.apply_op(Op::Insert {
                    parent,
                    child,
                    before,
                });
            }
            return;
        }
        // A small append at the end of a long region leaves every retained
        // row where it is. Insert only the new tail instead of scanning it
        // into a reorder plan and copying the parent's long child vectors.
        if let Some(retained) = self.small_tail_append(parent, &nodes, before) {
            // Insert the small tail right-to-left exactly as the row-by-row
            // path does: modal presentation and focus observe that order.
            let mut tail_before = before;
            for &child in nodes[retained..].iter().rev() {
                let _ = self.apply_op(Op::Insert {
                    parent,
                    child,
                    before: tail_before,
                });
                tail_before = Some(child);
            }
            return;
        }
        if let Some(keep) = self.begin_reorder_batch(parent, &nodes, before) {
            for &child in nodes.iter().rev() {
                if !keep.contains(&child) {
                    let _ = self.insert_in_reorder_batch(parent, child, before);
                }
                before = Some(child);
            }
            self.end_reorder_batch();
            return;
        }
        // Short lists and the cases outside the batch fast path take the
        // adjacency-preserving path directly: it needs no positions map,
        // LIS chain or rebuilt vectors.
        for &child in nodes.iter().rev() {
            // Looked for right before the node after it.
            let after = next;
            next = self.preceding(
                parent,
                child,
                before,
                after.and_then(|at| at.checked_sub(1)),
            );
            if next.is_none() {
                let _ = self.apply_op(Op::Insert {
                    parent,
                    child,
                    before,
                });
                // In the place `before` had, or right before it when
                // the child moved from before it: the node before it
                // is looked for next to it, so a node kept after new
                // ones is found without a search of the children.
                next = after.and_then(|at| {
                    let children = &self.nodes[parent_key? as usize].children;
                    std::iter::once(at).chain(at.checked_sub(1)).find(|&at| {
                        children
                            .get(at)
                            .is_some_and(|&c| self.nodes[c as usize].id == child)
                    })
                });
            }
            before = Some(child);
        }
    }

    /// Replaces materialized row placeholders in `region` in place without
    /// re-reconciling the rest of the region.
    ///
    /// Common 1-for-1 plain rows swap directly in `RegionState::children`,
    /// `parent.children`, and `layout.children` in strict O(1) without
    /// shifting vectors or triggering a host-wide binding sweep. Multi-element
    /// rows, empty rows, nested regions, nested component parents, slot fills,
    /// and special nodes (modals, overlays, ranked nodes) fall back to general
    /// insertion before the placeholder followed by releasing it.
    fn replace_row_placeholders(&mut self, region: u32, replacements: Vec<PlaceholderReplacement>) {
        let Some(mut state) = self.components.regions.remove(&region) else {
            return;
        };
        let host = state.host;
        let Some(mut inst) = self.components.instances.remove(&host) else {
            return;
        };
        let parent = state.parent;
        let nested = parent != host && self.is_host(parent);
        let fill = state.fill;
        let old_place = inst.children_at;
        let mut refilled = false;

        for rep in replacements {
            // Skip rows whose owner was already disposed (e.g. a subsequent
            // `items` update in the same batch removed the row).
            if !rep.owner.is_live() {
                continue;
            }
            let Some(slot) = state.find_placeholder(&rep.placeholder, rep.hint) else {
                continue;
            };
            let new: Vec<NewChild> = rep
                .elements
                .into_iter()
                .map(|el| NewChild::Made(Some(rep.owner), el))
                .collect();
            let (mut out, placeholder_at) =
                self.match_children(parent, Vec::new(), new, host, &mut inst);

            // Fast O(1) 1-for-1 in-place swap for the standard plain-parent case.
            if !nested
                && fill.is_none()
                && out.len() == 1
                && matches!(
                    out[0].part,
                    Part::Node | Part::Component(_) | Part::VirtualList
                )
                && state.children[slot].is_plain_placeholder()
                && !self.is_alias(state.children[slot].id)
                && !self
                    .components
                    .fill_holders
                    .contains(&state.children[slot].id)
            {
                let old_id = state.children[slot].id;
                let new_id = out[0].id;
                debug_assert!(inst.handlers.of(old_id).is_empty());
                debug_assert!(!inst.bound.contains_key(&old_id));
                debug_assert!(inst.event_handlers.of(old_id).is_empty());
                debug_assert!(inst.responders.get(old_id).is_none());
                if self.replace_placeholder_node_in_place(
                    parent,
                    old_id,
                    new_id,
                    slot,
                    &mut state.parent_offset,
                ) {
                    if let Some(index) = state.placeholder_index.as_mut() {
                        index.remove(&rep.placeholder);
                    }
                    let _old_exp = std::mem::replace(&mut state.children[slot], out.pop().unwrap());
                    self.update_preceding_anchors(
                        &state.children,
                        slot,
                        old_id,
                        Anchor::Node(new_id),
                        &mut inst,
                    );
                    continue;
                }
            }

            // General path: 0 elements, >1 elements, nested regions, nested
            // component parents, slot fills, or special nodes.
            let old_id = state.children[slot].id;
            let tail_anchor = self.anchor_after(&state.children[slot + 1..], &inst, state.anchor);
            let place = |after| {
                if nested {
                    Placement::Nested(parent, after)
                } else {
                    Placement::At(parent, after)
                }
            };
            self.set_region_anchors(&out, &inst, tail_anchor);
            if let Some(at) = placeholder_at {
                let at_place = place(self.anchor_after(&out[at + 1..], &inst, tail_anchor));
                self.place_children(&mut out, at, &mut inst, at_place);
            }
            self.place_filled(&mut out, &mut inst, tail_anchor, place);
            let mut nodes: Vec<NodeId> = Vec::with_capacity(out.len());
            for e in &out {
                match e.part {
                    Part::Children => inst.js_children.extend_into(&mut nodes),
                    Part::Filled(name) => {
                        if let Some(fill) = self.fill_of(&inst, name) {
                            nodes.extend(self.fill_nodes(fill));
                        }
                    }
                    Part::Region(_) | Part::Fill(_) => nodes.extend(self.placed(e)),
                    Part::Tooltip => {}
                    _ => nodes.push(e.id),
                }
            }
            let old_exp = if out.len() == 1 {
                if let Some(index) = state.placeholder_index.as_mut() {
                    index.remove(&rep.placeholder);
                }
                std::mem::replace(&mut state.children[slot], out.pop().unwrap())
            } else {
                state.placeholder_index = None;
                let removed = state.children.remove(slot);
                state.children.splice(slot..slot, out);
                removed
            };
            let new_anchor = self.anchor_after(&state.children[slot..], &inst, state.anchor);
            self.update_preceding_anchors(&state.children, slot, old_id, new_anchor, &mut inst);

            if fill.is_some() {
                self.release_expanded(old_exp);
                refilled = true;
            } else if nested {
                let before = self
                    .components
                    .instances
                    .get(&parent)
                    .and_then(|p| p.js_children.contains(&old_id).then_some(old_id))
                    .or_else(|| self.anchor_node(tail_anchor));
                self.place_in_nested(parent, &nodes, before);
                self.forget_nested(parent, old_id);
                self.release_expanded(old_exp);
            } else {
                let before = self
                    .key(parent)
                    .ok()
                    .zip(self.key(old_id).ok())
                    .and_then(|(pk, ok)| (self.nodes[ok as usize].parent == pk).then_some(old_id))
                    .or_else(|| self.anchor_node(tail_anchor));
                for &child in &nodes {
                    let _ = self.apply_op(Op::Insert {
                        parent,
                        child,
                        before,
                    });
                }
                self.release_expanded(old_exp);
            }
        }

        if inst.children_at != old_place {
            self.children_placed(host, &mut inst, old_place);
        }
        self.components.instances.insert(host, inst);
        self.components.regions.insert(region, state);
        if refilled && let Some(name) = fill {
            if let Some(mut inst) = self.components.instances.remove(&host) {
                self.note_passed(parent, name, host, &mut inst);
                self.components.instances.insert(host, inst);
            }
            self.refill(parent, name);
        }
    }

    /// Updates any preceding sibling region, `Children` placement, or `Filled`
    /// slot in `children[..slot]` whose anchor pointed to `Anchor::Node(old_id)`
    /// to `new_anchor`. Stops at the first concrete node or region (O(1) when
    /// `children[slot - 1]` is a normal row node).
    fn update_preceding_anchors(
        &mut self,
        children: &[Expanded],
        slot: usize,
        old_id: NodeId,
        new_anchor: Anchor,
        inst: &mut Instance,
    ) {
        for e in children[..slot].iter().rev() {
            match e.part {
                Part::Region(prev_region) => {
                    if let Some(prev) = self.components.regions.get_mut(&prev_region)
                        && prev.anchor == Anchor::Node(old_id)
                    {
                        prev.anchor = new_anchor;
                    }
                    break;
                }
                Part::Children => {
                    match &mut inst.children_at {
                        Placement::At(_, a) | Placement::Nested(_, a)
                            if *a == Anchor::Node(old_id) =>
                        {
                            *a = new_anchor;
                        }
                        _ => {}
                    }
                    if !inst.js_children.is_empty() {
                        break;
                    }
                }
                Part::Filled(name) => {
                    for fill in &mut inst.fills {
                        if fill.name == name {
                            match &mut fill.at {
                                Placement::At(_, a) | Placement::Nested(_, a)
                                    if *a == Anchor::Node(old_id) =>
                                {
                                    *a = new_anchor;
                                }
                                _ => {}
                            }
                        }
                    }
                }
                Part::Fill(_) | Part::Tooltip => {}
                _ if e.id != 0 => break,
                _ => {}
            }
        }
    }

    /// A region of the fill of slot `name` of the nested component hosted
    /// by `nested` changed: the nested view places the fill's nodes again,
    /// and its slot prop follows whether there are any.
    fn refill(&mut self, nested: NodeId, name: &'static str) {
        self.components.mark(nested);
        self.join_fill(nested, name, None);
        self.place_fill(nested, name);
    }

    /// Forgets what each affected host's view knew of the nodes and regions
    /// released since: their handlers, event handlers, responders, bindings
    /// and region memberships.
    fn forget_released_hosts(&mut self) {
        if self.components.released_hosts.is_empty() {
            return;
        }
        let hosts = std::mem::take(&mut self.components.released_hosts);
        for (host, released) in hosts {
            if let Some(mut inst) = self.components.instances.remove(&host) {
                self.forget_released(host, &mut inst, &released);
                self.components.instances.insert(host, inst);
            }
        }
    }

    fn keeps_view_node(&self, host: NodeId, id: NodeId) -> bool {
        id == host
            || self.components.owners.contains_key(&id)
            || self.components.slot_hosts.get(&id) == Some(&host)
            || self.adopted_host(id) == Some(host)
    }

    fn forget_released(
        &mut self,
        host: NodeId,
        inst: &mut Instance,
        released: &super::components::ReleasedHost,
    ) {
        #[cfg(test)]
        {
            self.components.cleanup_work.scans += 1;
            self.components.cleanup_work.entries += released.nodes.len() + released.regions.len();
        }
        // The app's slot nodes are JS's, not the view's: they keep what the
        // view gave them while they are its slots (and so do the app's
        // elements in them that take the slots' props). Re-check liveness
        // because another region in the same batch may have re-adopted a slot
        // target before this boundary ran.
        for &id in &released.nodes {
            if !self.keeps_view_node(host, id) {
                inst.handlers.remove(id);
                self.remove_event_handlers(inst, id);
                inst.responders.remove(id);
                inst.bound.remove(&id);
            } else if self.components.slot_hosts.get(&id) == Some(&host)
                && !self.components.slot_targets.contains_key(&id)
            {
                inst.handlers.remove(id);
                inst.responders.remove(id);
            }
        }
        for &region in &released.regions {
            if !self.components.regions.contains_key(&region) {
                inst.regions.remove(&region);
            }
        }
    }

    /// Releases the regions owned by a host's view (the host goes).
    pub(super) fn release_regions(&mut self, regions: rustc_hash::FxHashSet<u32>) {
        // Their nodes go too (a region inside another is released with it).
        for region in regions {
            #[cfg(test)]
            self.components
                .region_release_work
                .set(self.components.region_release_work.get() + 1);
            self.release_region(region);
        }
    }

    /// Releases region `region`'s nodes (its placeholder goes).
    pub(super) fn release_region(&mut self, region: u32) {
        if let Some(state) = self.components.regions.remove(&region) {
            self.components.record_released_region(state.host, region);
            for e in state.children {
                self.release_expanded(e);
            }
        }
    }
}

/// A placeholder element for a region of `tag` (it has no node).
pub(super) fn region_placeholder(region: u32) -> Expanded {
    let mut e = Expanded::js(0, Part::Region(region));
    e.tag = Tag::View;
    e
}

/// The region patches in a batch that a later run of the same region
/// replaced before the core applied them: everything they made went with
/// their run, so reconciling them would match the region's nodes against
/// nothing and release them all, and the later run would make every node
/// again (a scroll view in a `dynamic` read twice in one turn went back to
/// its start, #6188). One that still holds something applicable (an
/// `each` row made then and kept by the later run) is applied as before;
/// rows it made or kept that a later run dropped are not.
fn superseded_region_patches(patches: &[Patch]) -> rustc_hash::FxHashSet<usize> {
    let mut later = rustc_hash::FxHashSet::default();
    let mut skip = rustc_hash::FxHashSet::default();
    for (i, patch) in patches.iter().enumerate().rev() {
        let Patch::Region {
            region, elements, ..
        } = patch
        else {
            continue;
        };
        if !later.insert(*region)
            && !elements.is_empty()
            && elements.iter().all(|element| !element.applies())
        {
            skip.insert(i);
        }
    }
    skip
}

#[cfg(test)]
mod size_tests {
    use super::*;

    #[test]
    fn rare_attrs_keep_element_records_compact_and_default_equal() {
        let attrs_bytes = std::mem::size_of::<Attrs>();
        let expanded_bytes = std::mem::size_of::<Expanded>();
        let bound_bytes = std::mem::size_of::<BoundNode>();
        eprintln!(
            "sizes: Attrs={attrs_bytes}B Expanded={expanded_bytes}B BoundNode={bound_bytes}B"
        );
        assert!(attrs_bytes <= 120, "Attrs grew back to {attrs_bytes} bytes");
        assert!(
            expanded_bytes <= 320,
            "Expanded grew back to {expanded_bytes} bytes"
        );
        assert!(
            bound_bytes <= 240,
            "BoundNode grew back to {bound_bytes} bytes"
        );

        let mut cleared = Attrs::default();
        cleared.rare_mut().selectable_view = true;
        assert_ne!(cleared, Attrs::default());
        cleared.rare_mut().selectable_view = false;
        assert_eq!(cleared, Attrs::default());

        let mut props = Vec::new();
        cleared.changes(&Attrs::default(), &mut props);
        assert!(props.is_empty());
    }
}
