//! The native animation graph on the browser's main thread:
//! `requestAnimationFrame` ticks, drags and scroll offsets update it;
//! bound view properties go to the DOM as `["a", view, prop, value]`
//! items (the Android animator's design, `nsh-platform-android/src/animation.rs`).
//! Only properties that changed since they last went (or whose view was newly
//! bound, restyled, or re-inserted) are emitted ([`UiAnimation::outputs`]).

use nsh_core::{
    Color, GestureValues, MAX_TRANSFORMS, MountItem, Transform,
    animation::{
        AnimationOp, AnimationProp, AnimationValue, Finished, Graph, NodeId, ReachScratch,
    },
};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::encode::{Out, css_color, css_transform, inline_transform};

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
    /// [`Graph::drivers_epoch`] the compositor hand-off ([`UiAnimation::handoff`])
    /// last sampled at.
    handoff_epoch: Option<u64>,
    /// [`Graph::drivers_epoch`] at the last drawn frame: a hand-off waits
    /// for the driver set to hold still for one frame.
    seen_epoch: Option<u64>,
    /// Views playing a sampled Web Animation (`op_w`).
    handed: FxHashSet<u32>,
    /// Views whose Web Animation the next outputs cancel, its samples
    /// outdated by an operation ([`UiAnimation::outdate`]).
    taken_back: Vec<u32>,
    /// Views taken back that wait to be sampled again while the driver set
    /// is the one sampled.
    waiting: FxHashSet<u32>,
    /// An operation on a waiting view since the last drawn frame: it waits
    /// for a frame without one.
    outdated: bool,
    /// Values whose views were taken back since the last outputs.
    changed: FxHashSet<NodeId>,
    reach: ReachScratch,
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
            handoff_epoch: None,
            seen_epoch: None,
            handed: FxHashSet::default(),
            taken_back: Vec::new(),
            waiting: FxHashSet::default(),
            outdated: false,
            changed: FxHashSet::default(),
            reach: ReachScratch::default(),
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
        // A handed-off view rebound, restyled or deleted: its Web Animation
        // samples no longer hold, so the next frame samples again.
        if let MountItem::AnimationBindings { id, .. }
        | MountItem::ViewStyle { id, .. }
        | MountItem::Delete { id } = item
            && self.handed.contains(id)
        {
            if matches!(item, MountItem::Delete { .. }) {
                self.handed.remove(id);
            }
            self.handoff_epoch = None;
        }
        // A re-inserted subtree: the hand-offs are cancelled
        // ([`UiAnimation::outputs`]).
        if !self.handed.is_empty() && matches!(item, MountItem::Insert { .. }) {
            self.handoff_epoch = None;
        }
        if let MountItem::Animation(op) = item {
            self.outdate(op);
        }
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
        let value = self
            .graph
            .input_points(nsh_core::Points(if horizontal { x } else { y }));
        self.graph.set(node, value, &mut self.finished);
        true
    }

    /// A vertical scroll view is pulled `distance` past its top: feeds its
    /// pull value.
    pub(crate) fn pulled(&mut self, id: u32, distance: f32) -> bool {
        let Some(&node) = self.pulls.get(&id) else {
            return false;
        };
        let distance = self.graph.input_points(nsh_core::Points(distance.max(0.0)));
        self.graph.set(node, distance, &mut self.finished);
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
        let (tx, ty) = (
            self.graph.input_points(nsh_core::Points(tx)),
            self.graph.input_points(nsh_core::Points(ty)),
        );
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
        // Hand-offs whose samples no longer hold (the driver set changed
        // outside a frame, a value was set, a view rebound): the inline
        // values take over now, not at the next frame, which may not come
        // when nothing animates any more.
        if !self.handed.is_empty() && self.handoff_epoch != Some(self.graph.drivers_epoch()) {
            self.handoff_epoch = None;
            self.cancel_handoff(out);
        } else if self.handoff_epoch != Some(self.graph.drivers_epoch()) {
            // None is handed off (a drag took over the only one): the next
            // sampling takes all the views, so none waits.
            self.waiting.clear();
        }
        for view in self.taken_back.drain(..) {
            out.handoff(view, 0.0, 0.0, "");
        }
        self.changed.clear();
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

/// The step [`UiAnimation::handoff`] samples the graph at (s): a 60 Hz frame.
const HANDOFF_STEP: f64 = 1.0 / 60.0;
/// Animations ending later than this (s) are not handed off: the samples
/// would cost more than the stall they save.
const HANDOFF_MAX: f64 = 4.0;
/// More views than this moving at once stay on the per-frame writes: the
/// samples would hold the thread longer than a frame.
const HANDOFF_VIEWS: usize = 64;

impl UiAnimation {
    /// Takes back the hand-offs `op` outdates without always changing
    /// [`Graph::drivers_epoch`]: an animation replacing the one running on
    /// its value leaves the same values running. Only the views that read
    /// the node: the others' samples hold, and they stay on the compositor
    /// however often it changes. Other operations change the epoch (a
    /// composite's start, a stop) or touch nothing a sample has read.
    fn outdate(&mut self, op: &AnimationOp) {
        if self.handed.is_empty() && self.waiting.is_empty() {
            return;
        }
        let node = match *op {
            AnimationOp::Start { node, .. }
            | AnimationOp::Set { node, .. }
            | AnimationOp::SetOutput { node, .. }
            | AnimationOp::SetOffset { node, .. }
            | AnimationOp::FlattenOffset { node }
            | AnimationOp::ExtractOffset { node } => node,
            // Sets the values it recorded, whichever they are.
            AnimationOp::ResetComposite { .. } => {
                self.handoff_epoch = None;
                return;
            }
            // Another node may read the values now.
            _ => {
                self.changed.clear();
                return;
            }
        };
        // A value set again in the batch: its views are taken back already.
        if !self.changed.insert(node) {
            return;
        }
        let (node_views, bindings) = (&self.node_views, &self.bindings);
        let (handed, waiting) = (&mut self.handed, &mut self.waiting);
        let (taken_back, outdated) = (&mut self.taken_back, &mut self.outdated);
        self.graph.any_reachable([node], &mut self.reach, |read| {
            for &view in node_views.get(&read).into_iter().flatten() {
                let moves = bindings
                    .get(&view)
                    .is_some_and(|b| b.iter().any(|&(p, n)| n == read && on_compositor(p)));
                if moves && handed.remove(&view) {
                    taken_back.push(view);
                    waiting.insert(view);
                }
                *outdated |= moves && waiting.contains(&view);
            }
            false
        });
    }

    /// Hands the bound opacity and transform of views that move with an
    /// animation that ends by itself to the browser's compositor
    /// (#6333): when the graph's driver set changed, a copy of the graph is
    /// stepped at 60 Hz to the next deadline and each such view's values
    /// go out as a Web Animation's keyframes (`["w", view, start, ms,
    /// keyframes]`), which keeps moving while the main thread is held. The
    /// per-frame inline writes stay underneath it as the fallback and the
    /// end value. A change to the driver set (a start, an end, a grab)
    /// cancels and resamples them all, a retarget the views that read its
    /// value. `now` is the frame time in ms.
    pub(crate) fn handoff(&mut self, now_ms: f64, out: &mut Out) {
        let epoch = self.graph.drivers_epoch();
        let outdated = std::mem::take(&mut self.outdated);
        // The driver set sampled still runs: only views taken back since
        // are sampled, once a frame passed without another operation on
        // them: a value retargeted on every frame costs no samples, one
        // retargeted less often one sampling each time.
        let only = if self.handoff_epoch == Some(epoch) {
            if self.waiting.is_empty() || outdated {
                return;
            }
            Some(std::mem::take(&mut self.waiting))
        } else {
            None
        };
        // The driver set changed in this frame: the per-frame writes carry
        // it until it holds still for a frame, so staggered starts (a new
        // driver every frame) and a start's first frame cost no samples.
        if only.is_none() && self.seen_epoch != Some(epoch) {
            self.seen_epoch = Some(epoch);
            self.cancel_handoff(out);
            return;
        }
        let now = now_ms / 1000.0;
        let end = self
            .graph
            .deadline(now)
            .filter(|&end| end - now <= HANDOFF_MAX);
        // One that starts on its first frame has its deadline at `now`:
        // sample on the next frame, when it runs.
        self.handoff_epoch = Some(epoch);
        let Some(end) = end.filter(|&end| end - now >= 2.0 * HANDOFF_STEP) else {
            if only.is_none() {
                self.cancel_handoff(out);
            }
            return;
        };
        // The views whose opacity or transform reads an animating node,
        // and no scroll, pull or gesture value (inputs no sample can know).
        let mut moving = FxHashSet::default();
        let node_views = &self.node_views;
        self.graph.any_animating_reachable(&mut self.reach, |node| {
            if let Some(views) = node_views.get(&node) {
                moving.extend(views.iter().copied());
            }
            false
        });
        if let Some(only) = &only {
            moving.retain(|view| only.contains(view));
        }
        let mut inputs: Vec<NodeId> = self.scrolls.values().map(|&(n, _)| n).collect();
        inputs.extend(self.pulls.values().copied());
        for g in self.gestures.values() {
            let v = &g.values;
            inputs.extend(
                [v.pan_x, v.pan_y, v.pinch, v.rotation]
                    .into_iter()
                    .flatten(),
            );
        }
        let mut fed = FxHashSet::default();
        self.graph.any_reachable(inputs, &mut self.reach, |node| {
            fed.insert(node);
            false
        });
        let mut views: Vec<(u32, Vec<(AnimationProp, NodeId)>)> = moving
            .into_iter()
            .filter_map(|view| {
                let b: Vec<_> = self
                    .bindings
                    .get(&view)?
                    .iter()
                    .copied()
                    .filter(|&(p, _)| on_compositor(p))
                    .collect();
                let reads_input = b.iter().any(|(_, n)| fed.contains(n));
                (!b.is_empty() && !reads_input).then_some((view, b))
            })
            .collect();
        if views.len() > HANDOFF_VIEWS {
            if only.is_none() {
                self.cancel_handoff(out);
            }
            return;
        }
        views.sort_unstable_by_key(|v| v.0);
        let mut frames: Vec<Vec<(Option<f32>, Option<String>)>> = vec![Vec::new(); views.len()];
        let sample = |graph: &Graph, frames: &mut Vec<Vec<(Option<f32>, Option<String>)>>| {
            for ((view, b), f) in views.iter().zip(frames.iter_mut()) {
                f.push(sample_view(graph, &self.statics, *view, b));
            }
        };
        sample(&self.graph, &mut frames);
        let mut copy = self.graph.clone();
        let mut ignored = Vec::new();
        let mut t = now;
        let mut offsets = vec![0.0];
        while t < end {
            t = (t + HANDOFF_STEP).min(end);
            copy.tick_frame(t, &mut ignored);
            sample(&copy, &mut frames);
            offsets.push((t - now) / (end - now));
        }
        let ms = (end - now) * 1000.0;
        let mut handed = FxHashSet::default();
        for ((view, _), f) in views.iter().zip(frames) {
            if f.windows(2).all(|w| w[0] == w[1])
                || f.iter().any(|(o, _)| o.is_some_and(|o| !o.is_finite()))
            {
                continue;
            }
            let mut keys = String::from("[");
            for (i, (opacity, transform)) in f.iter().enumerate() {
                if i > 0 {
                    keys.push(',');
                }
                keys.push('{');
                let mut sep = "";
                if let Some(o) = opacity {
                    keys.push_str(&format!("\"opacity\":{o}"));
                    sep = ",";
                }
                if let Some(tr) = transform {
                    keys.push_str(sep);
                    keys.push_str("\"transform\":");
                    crate::encode::push_str(&mut keys, tr);
                    sep = ",";
                }
                keys.push_str(&format!("{sep}\"offset\":{}", offsets[i]));
                keys.push('}');
            }
            keys.push(']');
            out.handoff(*view, now_ms, ms, &keys);
            handed.insert(*view);
        }
        if only.is_some() {
            self.handed.extend(handed);
            return;
        }
        self.waiting.clear();
        for &view in self.handed.difference(&handed) {
            out.handoff(view, now_ms, 0.0, "");
        }
        self.handed = handed;
    }

    fn cancel_handoff(&mut self, out: &mut Out) {
        for view in self.handed.drain() {
            out.handoff(view, 0.0, 0.0, "");
        }
        self.waiting.clear();
    }
}

/// Whether bound property `prop` is one the compositor moves
/// ([`UiAnimation::handoff`]).
fn on_compositor(prop: AnimationProp) -> bool {
    matches!(prop, AnimationProp::Opacity | AnimationProp::Transform(_))
}

/// A view's bound opacity and transform (its CSS, the static transform
/// merged in) in `graph`.
fn sample_view(
    graph: &Graph,
    statics: &FxHashMap<u32, Transform>,
    view: u32,
    bindings: &[(AnimationProp, NodeId)],
) -> (Option<f32>, Option<String>) {
    let mut opacity = None;
    let mut overrides = [None; MAX_TRANSFORMS];
    let mut transformed = false;
    for &(prop, node) in bindings {
        match prop {
            AnimationProp::Opacity => opacity = Some(graph.eval(node).number()),
            AnimationProp::Transform(i) => {
                if let Some(o) = overrides.get_mut(i as usize) {
                    *o = Some(graph.eval(node).number());
                    transformed = true;
                }
            }
            _ => {}
        }
    }
    let transform = transformed.then(|| {
        let statics = statics.get(&view).copied().unwrap_or(Transform::IDENTITY);
        css_transform(&statics, |i| overrides[i])
            .trim_end()
            .to_string()
    });
    (opacity, transform)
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
            // A GPU view's animated prop goes to its renderer; the web has
            // no other native components.
            AnimationProp::ComponentSlot(slot) => {
                crate::gpu::set_animated(view, slot as usize, value)
            }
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
            let css = inline_transform(&statics, |i| overrides[i]);
            out.animation(view, "transform", css.trim_end());
        }
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::animation::{Composite, Driver, Easing, Extrapolate, MathOp, Operand, Output};

    use super::*;

    fn fade(ms: f32) -> UiAnimation {
        let mut a = UiAnimation::default();
        a.apply(&MountItem::Animation(AnimationOp::CreateValue {
            node: 1,
            value: 0.0,
        }));
        a.apply(&MountItem::AnimationBindings {
            id: 7,
            bindings: vec![(AnimationProp::Opacity, 1)],
        });
        a.apply(&MountItem::Animation(AnimationOp::Start {
            node: 1,
            animation: 1,
            driver: Driver::Timing {
                to: 1.0,
                duration_ms: ms,
                easing: Easing::Linear,
                delay_ms: 0.0,
                frame_rate: None,
            },
        }));
        a
    }

    fn handoff(a: &mut UiAnimation, now_ms: f64) -> String {
        a.tick(now_ms / 1000.0, true);
        let mut out = Out::new();
        a.handoff(now_ms, &mut out);
        out.finish()
    }

    #[test]
    fn a_running_fade_goes_to_the_compositor_once_and_is_cancelled_when_it_ends() {
        let mut a = fade(300.0);
        let mut sent = handoff(&mut a, 1000.0);
        if !sent.contains("[\"w\"") {
            sent = handoff(&mut a, 1016.0);
        }
        assert!(sent.contains("[\"w\",7,"), "{sent}");
        assert!(
            sent.contains("{\"opacity\":1,\"offset\":1}]"),
            "ends at 1: {sent}"
        );
        // Steady frames send nothing more.
        assert!(!handoff(&mut a, 1100.0).contains("[\"w\""));
        // The end cancels it.
        let ended = handoff(&mut a, 1400.0);
        assert!(ended.contains("[\"w\",7,0,0,null]"), "{ended}");
    }

    #[test]
    fn a_value_set_outside_a_frame_cancels_the_hand_off_at_once() {
        let mut a = fade(300.0);
        handoff(&mut a, 1000.0);
        assert!(handoff(&mut a, 1016.0).contains("[\"w\",7,"));
        a.apply(&MountItem::Animation(AnimationOp::Set {
            node: 1,
            value: 0.5,
        }));
        let mut out = Out::new();
        a.outputs(&mut out, false);
        let sent = out.finish();
        assert!(sent.contains("[\"w\",7,0,0,null]"), "{sent}");
    }

    fn start(a: &mut UiAnimation, animation: u32, driver: Driver) {
        a.apply(&MountItem::Animation(AnimationOp::Start {
            node: 1,
            animation,
            driver,
        }));
    }

    fn timing(to: f32) -> Driver {
        Driver::Timing {
            to,
            duration_ms: 300.0,
            easing: Easing::Linear,
            delay_ms: 0.0,
            frame_rate: None,
        }
    }

    fn spring(to: f32) -> Driver {
        Driver::Spring {
            to,
            stiffness: 300.0,
            damping: 30.0,
            mass: 1.0,
            velocity: None,
            frame_rate: None,
        }
    }

    fn batch(a: &mut UiAnimation) -> String {
        let mut out = Out::new();
        a.outputs(&mut out, false);
        out.finish()
    }

    #[test]
    fn an_animation_replacing_a_handed_off_one_takes_over_at_once() {
        for (name, first, second) in [
            ("timing to spring", timing(1.0), spring(0.0)),
            ("timing to timing", timing(1.0), timing(0.0)),
            ("spring to timing", spring(1.0), timing(0.0)),
            ("spring to spring", spring(1.0), spring(0.0)),
        ] {
            let mut a = fade(300.0);
            start(&mut a, 2, first);
            handoff(&mut a, 1000.0);
            let mut sent = handoff(&mut a, 1016.0);
            if !sent.contains("[\"w\"") {
                sent = handoff(&mut a, 1032.0);
            }
            assert!(sent.contains("[\"w\",7,"), "{name}: {sent}");
            handoff(&mut a, 1100.0);
            start(&mut a, 3, second);
            let sent = batch(&mut a);
            assert!(sent.contains("[\"w\",7,0,0,null]"), "{name}: {sent}");
            // The new one is handed off once it held still for a frame.
            assert!(!handoff(&mut a, 1116.0).contains("[\"w\""), "{name}");
            let sent = handoff(&mut a, 1132.0);
            assert!(sent.contains("[\"w\",7,1132"), "{name}: {sent}");
        }
    }

    #[test]
    fn a_loop_replacing_a_handed_off_animation_takes_over_at_once() {
        let mut a = fade(300.0);
        handoff(&mut a, 1000.0);
        assert!(handoff(&mut a, 1016.0).contains("[\"w\",7,"));
        a.apply(&MountItem::Animation(AnimationOp::StartComposite {
            animation: 2,
            key: 1,
            spec: Composite::Loop {
                child: Box::new(Composite::Run {
                    node: 1,
                    driver: timing(0.0),
                }),
                iterations: None,
                reset: true,
            },
        }));
        let sent = batch(&mut a);
        assert!(sent.contains("[\"w\",7,0,0,null]"), "{sent}");
    }

    #[test]
    fn a_value_retargeted_on_every_frame_leaves_other_motions_on_the_compositor() {
        let mut a = fade(1000.0);
        a.apply(&MountItem::Animation(AnimationOp::CreateValue {
            node: 2,
            value: 0.0,
        }));
        a.apply(&MountItem::AnimationBindings {
            id: 8,
            bindings: vec![(AnimationProp::Opacity, 2)],
        });
        a.apply(&MountItem::Animation(AnimationOp::Start {
            node: 2,
            animation: 2,
            driver: Driver::Timing {
                to: 1.0,
                duration_ms: 1000.0,
                easing: Easing::Linear,
                delay_ms: 0.0,
                frame_rate: None,
            },
        }));
        handoff(&mut a, 1000.0);
        let sent = handoff(&mut a, 1016.0);
        assert!(
            sent.contains("[\"w\",7,") && sent.contains("[\"w\",8,"),
            "{sent}"
        );
        for i in 0..20u32 {
            start(&mut a, 3 + i, timing(1.0 + i as f32));
            let sent = batch(&mut a);
            assert_eq!(sent.contains("[\"w\",7,0,0,null]"), i == 0, "{i}: {sent}");
            assert!(!sent.contains("[\"w\",8,"), "{i}: {sent}");
            let sent = handoff(&mut a, 1032.0 + 16.0 * f64::from(i));
            assert!(!sent.contains("[\"w\""), "{i}: {sent}");
        }
        // Held still for a frame, it goes back alone.
        let sent = handoff(&mut a, 1352.0);
        assert!(sent.contains("[\"w\",7,1352"), "{sent}");
        assert!(!sent.contains("[\"w\",8,"), "{sent}");
    }

    #[test]
    fn an_offset_set_under_a_hand_off_shows_at_once() {
        let mut a = fade(300.0);
        handoff(&mut a, 1000.0);
        assert!(handoff(&mut a, 1016.0).contains("[\"w\",7,"));
        a.apply(&MountItem::Animation(AnimationOp::SetOffset {
            node: 1,
            offset: -0.25,
        }));
        let sent = batch(&mut a);
        assert!(sent.contains("[\"w\",7,0,0,null]"), "{sent}");
    }

    /// What a `set()` of a value with many readers costs: they are walked
    /// once a batch, and not at all when no view is handed off or waits.
    #[test]
    fn the_readers_of_a_value_are_walked_once_a_batch() {
        let set = |a: &mut UiAnimation, value| {
            a.apply(&MountItem::Animation(AnimationOp::Set { node: 1, value }));
        };
        let mut a = fade(300.0);
        handoff(&mut a, 1000.0);
        assert!(handoff(&mut a, 1016.0).contains("[\"w\",7,"));
        start(&mut a, 2, timing(0.5));
        assert!(a.changed.contains(&1) && a.waiting.contains(&7));
        // The value stops with no view handed off any more: none waits.
        set(&mut a, 0.2);
        assert!(batch(&mut a).contains("[\"w\",7,0,0,null]"));
        assert!(a.changed.is_empty() && a.waiting.is_empty());
        set(&mut a, 0.3);
        assert!(a.changed.is_empty(), "nothing to take back: no walk");
    }

    /// Nodes reading value 2 through each input of each node kind.
    fn readers() -> Vec<(&'static str, AnimationOp)> {
        let diff_clamp = |input, min, max| AnimationOp::CreateDiffClamp {
            node: 3,
            input,
            min,
            max,
            snap: false,
        };
        let math = |a, b| AnimationOp::CreateMath {
            node: 3,
            op: MathOp::Add,
            a,
            b,
        };
        let (read, one) = (Operand::Node(2), Operand::Const(1.0));
        vec![
            (
                "interpolate",
                AnimationOp::CreateInterpolate {
                    node: 3,
                    input: 2,
                    input_range: vec![0.0, 1.0],
                    output: Output::Numbers(vec![0.0, 1.0]),
                    extrapolate_left: Extrapolate::Clamp,
                    extrapolate_right: Extrapolate::Clamp,
                    easing: Easing::Linear,
                },
            ),
            ("diffClamp input", diff_clamp(2, one, one)),
            ("diffClamp min", diff_clamp(1, read, one)),
            ("diffClamp max", diff_clamp(1, one, read)),
            ("math a", math(read, one)),
            ("math b", math(one, read)),
        ]
    }

    /// A fade of view 7, whose opacity also reads value 2 through `reader`.
    fn fade_reading(reader: AnimationOp) -> UiAnimation {
        let mut a = fade(300.0);
        for op in [
            AnimationOp::CreateValue {
                node: 2,
                value: 0.0,
            },
            reader,
            AnimationOp::CreateMath {
                node: 4,
                op: MathOp::Add,
                a: Operand::Node(1),
                b: Operand::Node(3),
            },
        ] {
            a.apply(&MountItem::Animation(op));
        }
        a.apply(&MountItem::AnimationBindings {
            id: 7,
            bindings: vec![(AnimationProp::Opacity, 4)],
        });
        a
    }

    #[test]
    fn a_change_to_any_input_of_a_handed_off_view_shows_at_once() {
        for (name, reader) in readers() {
            for op in [
                AnimationOp::Set {
                    node: 2,
                    value: 0.5,
                },
                AnimationOp::SetOffset {
                    node: 2,
                    offset: 0.5,
                },
            ] {
                let mut a = fade_reading(reader.clone());
                handoff(&mut a, 1000.0);
                let sent = handoff(&mut a, 1016.0);
                assert!(sent.contains("[\"w\",7,"), "{name}: {sent}");
                a.apply(&MountItem::Animation(op.clone()));
                let sent = batch(&mut a);
                assert!(
                    sent.contains("[\"w\",7,0,0,null]"),
                    "{name}, {op:?}: {sent}"
                );
            }
        }
    }

    #[test]
    fn a_view_reading_a_drag_through_any_input_stays_on_the_main_thread() {
        for (name, reader) in readers() {
            let mut a = fade_reading(reader);
            a.apply(&MountItem::Gestures {
                id: 9,
                values: GestureValues {
                    pan_x: Some(2),
                    ..Default::default()
                },
            });
            handoff(&mut a, 1000.0);
            let sent = handoff(&mut a, 1016.0);
            assert!(!sent.contains("[\"w\""), "{name}: {sent}");
        }
    }

    #[test]
    fn a_view_read_by_a_drag_stays_on_the_main_thread() {
        let mut a = fade(300.0);
        a.apply(&MountItem::Gestures {
            id: 9,
            values: GestureValues {
                pan_x: Some(1),
                ..Default::default()
            },
        });
        handoff(&mut a, 1000.0);
        assert!(!handoff(&mut a, 1016.0).contains("[\"w\""));
    }

    /// The cost of one hand-off: a graph copy stepped through a 300 ms fade.
    #[test]
    fn handoff_cost() {
        let mut total = 0.0;
        let runs = 200;
        for _ in 0..runs {
            let mut a = fade(300.0);
            handoff(&mut a, 1000.0);
            a.tick(1.016, true);
            let mut out = Out::new();
            let t = std::time::Instant::now();
            a.handoff(1016.0, &mut out);
            total += t.elapsed().as_secs_f64();
        }
        println!(
            "handoff of a 300 ms fade: {:.1} us",
            total / runs as f64 * 1e6
        );
    }
}
