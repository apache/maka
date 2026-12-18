//! The native animation graph on the browser's main thread:
//! `requestAnimationFrame` ticks, drags and scroll offsets update it;
//! bound view properties go to the DOM as `["a", view, prop, value]`
//! items (the Android animator's design, `nsh-platform-android/src/animation.rs`).
//! Only properties that changed since they last went (or whose view was newly
//! bound, restyled, or re-inserted) are emitted ([`UiAnimation::outputs`]).

use nsh_core::{
    Color, GestureValues, MAX_TRANSFORMS, MountItem, Transform,
    animation::{AnimationProp, AnimationValue, Finished, Graph, NodeId},
};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::encode::{Out, css_color, css_transform};

#[derive(Default)]
struct Gestures {
    values: GestureValues,
    /// Values when the gesture began: pan x, pan y, pinch, rotation.
    start: [f32; 4],
}

/// What [`UiAnimation::outputs`] last sent for each bound slot of one view.
#[derive(Default)]
struct SentView {
    opacity: Option<AnimationValue>,
    background_color: Option<AnimationValue>,
    border_color: Option<AnimationValue>,
    color: Option<AnimationValue>,
    transform: Option<[Option<f32>; MAX_TRANSFORMS]>,
    sticky: Option<AnimationValue>,
    canvas: FxHashMap<u16, AnimationValue>,
}

fn anim_value_eq(a: AnimationValue, b: AnimationValue) -> bool {
    match (a, b) {
        (AnimationValue::Number(x), AnimationValue::Number(y)) => x.to_bits() == y.to_bits(),
        (AnimationValue::Color(x), AnimationValue::Color(y)) => x == y,
        _ => false,
    }
}

fn opt_f32_eq(a: Option<f32>, b: Option<f32>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x.to_bits() == y.to_bits(),
        (None, None) => true,
        _ => false,
    }
}

fn transforms_eq(a: &[Option<f32>; MAX_TRANSFORMS], b: &[Option<f32>; MAX_TRANSFORMS]) -> bool {
    a.iter().zip(b.iter()).all(|(&x, &y)| opt_f32_eq(x, y))
}

fn update_value(slot: &mut Option<AnimationValue>, value: AnimationValue, all: bool) -> bool {
    if !all && slot.is_some_and(|last| anim_value_eq(last, value)) {
        return false;
    }
    *slot = Some(value);
    true
}

pub(crate) struct UiAnimation {
    graph: Graph,
    pub(crate) finished: Vec<Finished>,
    /// View id -> bound properties.
    bindings: FxHashMap<u32, Vec<(AnimationProp, NodeId)>>,
    /// Animation node id -> view ids that bind this node (reverse index of `bindings`).
    node_views: FxHashMap<NodeId, Vec<u32>>,
    /// Views whose bound properties need evaluation on the next incremental
    /// [`UiAnimation::outputs`].
    dirty_views: FxHashSet<u32>,
    /// Views' CSS properties written inline that are bound no more (a view
    /// taken over by an element without them): the next outputs clear them,
    /// so the view shows its own style again.
    unbound: Vec<(u32, &'static str)>,
    /// View id -> static transform list, whose animated entries the
    /// bindings replace.
    statics: FxHashMap<u32, Transform>,
    gestures: FxHashMap<u32, Gestures>,
    /// Scroll view id -> (value node, horizontal).
    scrolls: FxHashMap<u32, (NodeId, bool)>,
    /// Vertical scroll view id -> pull value node.
    pulls: FxHashMap<u32, NodeId>,
    /// Scroll view id -> its sticky cells that stick an animated value
    /// further in, with that value's node.
    sticky: FxHashMap<u32, Vec<(u32, NodeId)>>,
    /// Sticky cell id -> `(scroll_view_id, offset_node)` for animated sticky offsets.
    sticky_nodes: FxHashMap<u32, (u32, NodeId)>,
    /// Animation node id -> sticky cell ids reading this node as their offset.
    node_sticky: FxHashMap<NodeId, Vec<u32>>,
    /// Sticky cell ids whose animated offset needs evaluation on the next
    /// incremental [`UiAnimation::outputs`].
    dirty_sticky: FxHashSet<u32>,
    /// View id -> what [`UiAnimation::outputs`] last sent for each of its
    /// slots.
    sent: FxHashMap<u32, SentView>,
    /// Views removed from the DOM without being deleted yet: if re-inserted,
    /// `nsh.js` skipped `op_a` updates while they (or their descendants) were
    /// off-page, so their bound values are re-sent.
    detached: FxHashSet<u32>,
    /// Reusable scratch buffers for draining dirty nodes and iterating dirty
    /// views/sticky cells without allocating on hot paths.
    scratch_nodes: Vec<NodeId>,
    scratch_views: Vec<u32>,
}

impl Default for UiAnimation {
    fn default() -> Self {
        Self {
            graph: Graph::new_tracked(),
            finished: Vec::new(),
            bindings: FxHashMap::default(),
            node_views: FxHashMap::default(),
            dirty_views: FxHashSet::default(),
            unbound: Vec::new(),
            statics: FxHashMap::default(),
            gestures: FxHashMap::default(),
            scrolls: FxHashMap::default(),
            pulls: FxHashMap::default(),
            sticky: FxHashMap::default(),
            sticky_nodes: FxHashMap::default(),
            node_sticky: FxHashMap::default(),
            dirty_sticky: FxHashSet::default(),
            sent: FxHashMap::default(),
            detached: FxHashSet::default(),
            scratch_nodes: Vec::new(),
            scratch_views: Vec::new(),
        }
    }
}

/// The CSS property `nsh.js` writes a bound property into (`op_a`), for
/// those it writes inline.
fn inline_property(prop: AnimationProp) -> Option<&'static str> {
    match prop {
        AnimationProp::Opacity => Some("opacity"),
        AnimationProp::BackgroundColor => Some("background-color"),
        AnimationProp::BorderColor => Some("border-color"),
        AnimationProp::Color => Some("color"),
        AnimationProp::Transform(_) => Some("transform"),
        _ => None,
    }
}

fn value_css(v: AnimationValue) -> String {
    match v {
        AnimationValue::Color(c) => css_color(Color(c)),
        other => other.number().to_string(),
    }
}

impl UiAnimation {
    fn unlink_view_nodes(&mut self, id: u32, old: &[(AnimationProp, NodeId)]) {
        for &(_, node) in old {
            if let Some(views) = self.node_views.get_mut(&node) {
                if let Some(pos) = views.iter().position(|&v| v == id) {
                    views.swap_remove(pos);
                }
                if views.is_empty() {
                    self.node_views.remove(&node);
                }
            }
        }
    }

    fn link_view_nodes(&mut self, id: u32, bindings: &[(AnimationProp, NodeId)]) {
        for &(_, node) in bindings {
            let views = self.node_views.entry(node).or_default();
            if !views.contains(&id) {
                views.push(id);
            }
        }
    }

    fn unlink_sticky_node(&mut self, cell: u32, node: NodeId) {
        if let Some(cells) = self.node_sticky.get_mut(&node) {
            if let Some(pos) = cells.iter().position(|&c| c == cell) {
                cells.swap_remove(pos);
            }
            if cells.is_empty() {
                self.node_sticky.remove(&node);
            }
        }
    }

    fn unlink_sticky_cell(&mut self, owner: u32, cell: u32, node: NodeId) {
        if self.sticky_nodes.get(&cell) == Some(&(owner, node)) {
            self.sticky_nodes.remove(&cell);
            self.unlink_sticky_node(cell, node);
            self.dirty_sticky.remove(&cell);
        }
    }

    fn link_sticky_cell(&mut self, owner: u32, cell: u32, node: NodeId) {
        if let Some((_, old_node)) = self.sticky_nodes.insert(cell, (owner, node))
            && old_node != node
        {
            self.unlink_sticky_node(cell, old_node);
        }
        let cells = self.node_sticky.entry(node).or_default();
        if !cells.contains(&cell) {
            cells.push(cell);
        }
        self.dirty_sticky.insert(cell);
    }

    fn sync_dirty(&mut self) {
        self.scratch_nodes.clear();
        self.graph.drain_dirty(&mut self.scratch_nodes);
        for &node in &self.scratch_nodes {
            if let Some(views) = self.node_views.get(&node) {
                self.dirty_views.extend(views.iter().copied());
            }
            if let Some(cells) = self.node_sticky.get(&node) {
                self.dirty_sticky.extend(cells.iter().copied());
            }
        }
        self.scratch_nodes.clear();
    }

    /// Takes the animation items of a batch; true if the item was one
    /// (only animation items are consumed; the others are also looked at).
    pub(crate) fn apply(&mut self, item: &MountItem) {
        match item {
            MountItem::Animation(op) => self.graph.apply(op.clone(), &mut self.finished),
            MountItem::AnimationBindings { id, bindings } => {
                let kept = |css| {
                    bindings
                        .iter()
                        .any(|&(p, _)| inline_property(p) == Some(css))
                };
                if let Some(old) = self.bindings.remove(id) {
                    for &(prop, _) in &old {
                        if let Some(css) = inline_property(prop)
                            && !kept(css)
                            && !self.unbound.contains(&(*id, css))
                        {
                            self.unbound.push((*id, css));
                        }
                    }
                    self.unlink_view_nodes(*id, &old);
                }
                if bindings.is_empty() {
                    self.dirty_views.remove(id);
                } else {
                    self.link_view_nodes(*id, bindings);
                    self.bindings.insert(*id, bindings.clone());
                    self.dirty_views.insert(*id);
                }
                self.sent.remove(id);
            }
            MountItem::ViewStyle { id, style } => {
                let prev = self.statics.insert(*id, style.transform);
                if prev != Some(style.transform) {
                    if let Some(sv) = self.sent.get_mut(id) {
                        sv.transform = None;
                    }
                    if self.bindings.contains_key(id) {
                        self.dirty_views.insert(*id);
                    }
                }
            }
            MountItem::Canvas { id, .. } | MountItem::Shader { id, .. } => {
                if let Some(sv) = self.sent.get_mut(id) {
                    sv.canvas.clear();
                }
                if self.bindings.contains_key(id) {
                    self.dirty_views.insert(*id);
                }
            }
            MountItem::ModalConfig { id, .. } | MountItem::ScreenConfig { id, .. } => {
                self.sent.remove(id);
                if self.bindings.contains_key(id) {
                    self.dirty_views.insert(*id);
                }
            }
            MountItem::Remove { id } => {
                self.detached.insert(*id);
            }
            MountItem::Insert { child, .. } => {
                if self.detached.remove(child) {
                    // A previously detached subtree may contain bound
                    // descendants whose updates `nsh.js` skipped while off-page.
                    self.sent.clear();
                    self.dirty_views.extend(self.bindings.keys().copied());
                    self.dirty_sticky.extend(self.sticky_nodes.keys().copied());
                } else if self.bindings.contains_key(child) {
                    self.sent.remove(child);
                    self.dirty_views.insert(*child);
                }
            }
            MountItem::Gestures { id, values } => {
                if values.is_empty() {
                    self.gestures.remove(id);
                } else {
                    self.gestures.entry(*id).or_default().values = *values;
                }
            }
            MountItem::ScrollConfig {
                id,
                horizontal,
                scroll_value,
                pull_value,
                ..
            } => {
                match scroll_value {
                    Some(node) => {
                        self.scrolls.insert(*id, (*node, *horizontal));
                    }
                    None => {
                        self.scrolls.remove(id);
                    }
                }
                match pull_value.filter(|_| !*horizontal) {
                    Some(node) => {
                        self.pulls.insert(*id, node);
                    }
                    None => {
                        self.pulls.remove(id);
                    }
                }
            }
            MountItem::StickyCells { id, cells } => {
                if let Some(prev) = self.sticky.remove(id) {
                    for (cell, old_node) in prev {
                        self.unlink_sticky_cell(*id, cell, old_node);
                        if let Some(sv) = self.sent.get_mut(&cell) {
                            sv.sticky = None;
                        }
                    }
                }
                let animated: Vec<(u32, NodeId)> = cells
                    .iter()
                    .filter_map(|c| Some((c.cell, c.offset?)))
                    .collect();
                for &(cell, node) in &animated {
                    if let Some(sv) = self.sent.get_mut(&cell) {
                        sv.sticky = None;
                    }
                    self.link_sticky_cell(*id, cell, node);
                }
                if !animated.is_empty() {
                    self.sticky.insert(*id, animated);
                }
            }
            MountItem::Delete { id } => {
                if let Some(old) = self.bindings.remove(id) {
                    self.unlink_view_nodes(*id, &old);
                }
                self.dirty_views.remove(id);
                self.statics.remove(id);
                self.gestures.remove(id);
                self.scrolls.remove(id);
                self.pulls.remove(id);
                self.detached.remove(id);
                if let Some(prev) = self.sticky.remove(id) {
                    for (cell, node) in prev {
                        self.unlink_sticky_cell(*id, cell, node);
                        if let Some(sv) = self.sent.get_mut(&cell) {
                            sv.sticky = None;
                        }
                    }
                }
                if let Some((owner, node)) = self.sticky_nodes.get(id).copied() {
                    self.unlink_sticky_cell(owner, *id, node);
                }
                self.dirty_sticky.remove(id);
                self.sent.remove(id);
            }
            _ => {}
        }
    }

    /// Steps the graph to `now`: a display frame (`drawn`) or a deadline's
    /// tick while frames stop, which keeps the real time
    /// ([`Graph::tick_frame`]).
    pub(crate) fn tick(&mut self, now: f64, drawn: bool) -> bool {
        if drawn {
            self.graph.tick_frame(now, &mut self.finished)
        } else {
            self.graph.tick(now, &mut self.finished)
        }
    }

    pub(crate) fn animating(&self) -> bool {
        self.graph.is_animating()
    }

    /// When the graph next has an animation that ends by itself to end
    /// (seconds, the clock [`UiAnimation::tick`] is given): what the page
    /// ticks it at while no animation frames come ([`Graph::deadline`]).
    pub(crate) fn deadline(&self, now: f64) -> Option<f64> {
        self.graph.deadline(now)
    }

    /// Whether the graph runs an animation that ends by itself (not one
    /// looping forever, which no test step waits for).
    #[cfg(feature = "dev")]
    pub(crate) fn finishing(&self) -> bool {
        self.graph.is_finishing()
    }

    /// Scroll view `id` came to rest: the snapping values that follow its
    /// scroll value settle (the next frame request runs them).
    pub(crate) fn scroll_ended(&mut self, id: u32) {
        if let Some(&(node, _)) = self.scrolls.get(&id) {
            self.graph.settle(node);
        }
    }

    /// A scroll view moved: feeds its scroll value.
    pub(crate) fn scrolled(&mut self, id: u32, x: f32, y: f32) -> bool {
        let Some(&(node, horizontal)) = self.scrolls.get(&id) else {
            return false;
        };
        self.graph
            .set(node, if horizontal { x } else { y }, &mut self.finished);
        true
    }

    /// A vertical scroll view is pulled `distance` past its top: feeds its
    /// pull value.
    pub(crate) fn pulled(&mut self, id: u32, distance: f32) -> bool {
        let Some(&node) = self.pulls.get(&id) else {
            return false;
        };
        self.graph.set(node, distance.max(0.0), &mut self.finished);
        true
    }

    /// A drag began: grabbing an animating value stops it where it is.
    pub(crate) fn pan_began(&mut self, id: u32) {
        let graph = &self.graph;
        if let Some(g) = self.gestures.get_mut(&id) {
            g.start[0] = g.values.pan_x.and_then(|n| graph.value(n)).unwrap_or(0.0);
            g.start[1] = g.values.pan_y.and_then(|n| graph.value(n)).unwrap_or(0.0);
        }
    }

    /// The drag moved by `(tx, ty)` points since it began.
    pub(crate) fn pan_moved(&mut self, id: u32, tx: f32, ty: f32) {
        let Some(g) = self.gestures.get(&id) else {
            return;
        };
        let (x, y, start) = (g.values.pan_x, g.values.pan_y, g.start);
        if let Some(n) = x {
            self.graph.set(n, start[0] + tx, &mut self.finished);
        }
        if let Some(n) = y {
            self.graph.set(n, start[1] + ty, &mut self.finished);
        }
    }

    /// The values the drag on `id` moves (`pan.x`, `pan.y`).
    pub(crate) fn pan_values(&self, id: u32) -> (Option<f32>, Option<f32>) {
        let Some(g) = self.gestures.get(&id) else {
            return (None, None);
        };
        (
            g.values.pan_x.and_then(|n| self.graph.value(n)),
            g.values.pan_y.and_then(|n| self.graph.value(n)),
        )
    }

    /// A pinch (`rotation` false) or two-finger rotation began.
    pub(crate) fn transform_began(&mut self, id: u32, rotation: bool) {
        let graph = &self.graph;
        if let Some(g) = self.gestures.get_mut(&id) {
            let (node, slot, default) = if rotation {
                (g.values.rotation, 3, 0.0)
            } else {
                (g.values.pinch, 2, 1.0)
            };
            g.start[slot] = node.and_then(|n| graph.value(n)).unwrap_or(default);
        }
    }

    /// The pinch scale (or rotation in degrees) since the gesture began.
    pub(crate) fn transform_moved(&mut self, id: u32, rotation: bool, amount: f32) {
        let Some(g) = self.gestures.get(&id) else {
            return;
        };
        if rotation {
            if let Some(n) = g.values.rotation {
                let v = g.start[3] + amount;
                self.graph.set(n, v, &mut self.finished);
            }
        } else if let Some(n) = g.values.pinch {
            let v = g.start[2] * amount;
            self.graph.set(n, v, &mut self.finished);
        }
    }

    /// The bound properties' current values, after clearing the ones bound
    /// no more (`nsh.js` removes an inline property set to ""). When `all`
    /// is true every bound value goes; otherwise only values that changed
    /// since they last went (or whose view was newly bound, restyled, or
    /// re-inserted) are emitted.
    pub(crate) fn outputs(&mut self, out: &mut Out, all: bool) {
        self.sync_dirty();
        for (view, css) in self.unbound.drain(..) {
            out.animation(view, css, "");
        }
        if all {
            self.dirty_views.clear();
            self.dirty_sticky.clear();
            for (&view, bindings) in &self.bindings {
                emit_view(
                    &self.graph,
                    &self.statics,
                    &mut self.sent,
                    view,
                    bindings,
                    out,
                    true,
                );
            }
            for cells in self.sticky.values() {
                for &(cell, node) in cells {
                    let value = self.graph.eval(node);
                    let sent = self.sent.entry(cell).or_default();
                    if update_value(&mut sent.sticky, value, true) {
                        out.animation(cell, "sticky-offset", &value.number().to_string());
                    }
                }
            }
            return;
        }
        if !self.dirty_views.is_empty() {
            self.scratch_views.clear();
            self.scratch_views.extend(self.dirty_views.drain());
            for &view in &self.scratch_views {
                let Some(bindings) = self.bindings.get(&view) else {
                    continue;
                };
                emit_view(
                    &self.graph,
                    &self.statics,
                    &mut self.sent,
                    view,
                    bindings,
                    out,
                    false,
                );
            }
            self.scratch_views.clear();
        }
        // Sticky cells whose animated offset changed (`nsh.js` moves their
        // sticky inset).
        if !self.dirty_sticky.is_empty() {
            self.scratch_views.extend(self.dirty_sticky.drain());
            for &cell in &self.scratch_views {
                let Some(&(_, node)) = self.sticky_nodes.get(&cell) else {
                    continue;
                };
                let value = self.graph.eval(node);
                let sent = self.sent.entry(cell).or_default();
                if update_value(&mut sent.sticky, value, false) {
                    out.animation(cell, "sticky-offset", &value.number().to_string());
                }
            }
            self.scratch_views.clear();
        }
    }
}

fn emit_view(
    graph: &Graph,
    statics: &FxHashMap<u32, Transform>,
    sent_map: &mut FxHashMap<u32, SentView>,
    view: u32,
    bindings: &[(AnimationProp, NodeId)],
    out: &mut Out,
    all: bool,
) {
    let sent = sent_map.entry(view).or_default();
    let mut overrides = [None; MAX_TRANSFORMS];
    let mut transformed = false;
    for &(prop, node) in bindings {
        let value = graph.eval(node);
        match prop {
            // `nsh.js` puts these on the border overlay and the
            // text's runs.
            AnimationProp::BorderColor => {
                if update_value(&mut sent.border_color, value, all) {
                    out.animation(view, "border-color", &value_css(value));
                }
            }
            AnimationProp::Color => {
                if update_value(&mut sent.color, value, all) {
                    out.animation(view, "color", &value_css(value));
                }
            }
            AnimationProp::Opacity => {
                if update_value(&mut sent.opacity, value, all) {
                    out.animation(view, "opacity", &value.number().to_string());
                }
            }
            AnimationProp::BackgroundColor => {
                if update_value(&mut sent.background_color, value, all) {
                    out.animation(view, "background-color", &value_css(value));
                }
            }
            AnimationProp::CanvasArg(k) => {
                let same = !all
                    && sent
                        .canvas
                        .get(&k)
                        .is_some_and(|&last| anim_value_eq(last, value));
                if !same {
                    sent.canvas.insert(k, value);
                    out.animation(view, &format!("canvas:{k}"), &value_css(value));
                }
            }
            AnimationProp::Transform(i) => {
                if let Some(o) = overrides.get_mut(i as usize) {
                    *o = Some(value.number());
                    transformed = true;
                }
            }
            // The scroll view's (`sticky` below), never bound.
            AnimationProp::StickyTop | AnimationProp::StickyLeft => {}
            // No registered native components on the web.
            AnimationProp::ComponentSlot(_) => {}
        }
    }
    if transformed {
        let same = !all
            && sent
                .transform
                .is_some_and(|last| transforms_eq(&last, &overrides));
        if !same {
            sent.transform = Some(overrides);
            let statics = statics.get(&view).copied().unwrap_or(Transform::IDENTITY);
            let css = css_transform(&statics, |i| overrides[i]);
            out.animation(view, "transform", css.trim_end());
        }
    }
}
