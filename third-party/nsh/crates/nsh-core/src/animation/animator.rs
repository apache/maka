//! The graph on a desktop backend's main thread, without the views: the
//! backend's frame clock ticks it, drags and scroll offsets update it, and
//! [`Animator::write`] hands each bound view its [`AnimValues`] (the
//! Android animator's design, `nsh-platform-android/src/anim.rs`). The
//! backends store the values in their views and redraw them.

use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use super::{AnimatedPropValue, AnimationProp, AnimationValue, Finished, Graph, NodeId};
use crate::{
    Color, GestureValues, MAX_TRANSFORMS, MountItem,
    geometry::{Point, Points},
};

/// Values native animations set on a view; they win over the style's.
#[non_exhaustive]
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct AnimValues {
    /// Animated opacity.
    pub opacity: Option<f32>,
    /// Animated background color.
    pub background: Option<Color>,
    /// Animated entries of the transform list (by position).
    pub transform: [Option<f32>; MAX_TRANSFORMS],
    /// Animated border color (every side).
    pub border_color: Option<Color>,
    /// Animated text color (a text view's runs, an input's text).
    pub color: Option<Color>,
}

#[derive(Default, Clone)]
struct Gestures {
    values: GestureValues,
    /// Values when the gesture began: pan x, pan y, pinch, rotation.
    start: [f32; 4],
}

/// The graph of one surface, with what binds it to views, gestures and
/// scroll views.
#[non_exhaustive]
#[derive(Clone)]
pub struct Animator {
    graph: Graph,
    /// Animations that finished, for the backend to report to JS.
    pub finished: Vec<Finished>,
    /// View id -> bound properties.
    bindings: FxHashMap<u32, Vec<(AnimationProp, NodeId)>>,
    /// Node id -> view ids that bind this node (reverse index of `bindings`).
    node_views: FxHashMap<NodeId, Vec<u32>>,
    /// Views whose non-component bindings need evaluation on the next
    /// [`Animator::write_dirty`].
    dirty_views: FxHashSet<u32>,
    /// Views whose `ComponentSlot` bindings need evaluation on the next
    /// [`Animator::write_components`].
    dirty_component_views: FxHashSet<u32>,
    /// Views whose bindings became empty since the last [`Animator::write`] or
    /// [`Animator::write_dirty`]: written once with [`AnimValues::default`] so
    /// backends drop stale values.
    cleared: Vec<u32>,
    gestures: FxHashMap<u32, Gestures>,
    /// Scroll view id -> (value node, horizontal).
    scrolls: FxHashMap<u32, (NodeId, bool)>,
    /// Vertical scroll view id -> pull value node.
    pulls: FxHashMap<u32, NodeId>,
    /// Scroll views with sticky cells that stick an animated value further
    /// in (`StickyCell::offset`): pinned again on the graph's frames.
    sticky: Vec<u32>,
    /// A view's canvas slot values while they are written (reused: written
    /// on every frame).
    canvas_args: Vec<(u16, AnimationValue)>,
    /// Native component view id -> the names of its animated prop slots.
    component_slots: FxHashMap<u32, Vec<Arc<str>>>,
    /// (view, slot) -> the value last written to the component.
    component_values: FxHashMap<(u32, u16), AnimatedPropValue>,
    /// Reusable scratch buffers for draining dirty nodes and iterating dirty
    /// views without allocating on hot paths.
    scratch_nodes: Vec<NodeId>,
    scratch_views: Vec<u32>,
}

impl Default for Animator {
    fn default() -> Self {
        Self {
            graph: Graph::new_tracked(),
            finished: Vec::new(),
            bindings: FxHashMap::default(),
            node_views: FxHashMap::default(),
            dirty_views: FxHashSet::default(),
            dirty_component_views: FxHashSet::default(),
            cleared: Vec::new(),
            gestures: FxHashMap::default(),
            scrolls: FxHashMap::default(),
            pulls: FxHashMap::default(),
            sticky: Vec::new(),
            canvas_args: Vec::new(),
            component_slots: FxHashMap::default(),
            component_values: FxHashMap::default(),
            scratch_nodes: Vec::new(),
            scratch_views: Vec::new(),
        }
    }
}

impl Animator {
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

    /// Drains invalidated graph nodes into the dirty view sets.
    fn sync_dirty(&mut self) {
        self.scratch_nodes.clear();
        self.graph.drain_dirty(&mut self.scratch_nodes);
        for i in 0..self.scratch_nodes.len() {
            let node = self.scratch_nodes[i];
            if let Some(views) = self.node_views.get(&node) {
                for &view in views {
                    self.dirty_views.insert(view);
                    if self.component_slots.contains_key(&view) {
                        self.dirty_component_views.insert(view);
                    }
                }
            }
        }
        self.scratch_nodes.clear();
    }

    /// Looks at one item of a batch: animation ops and bindings, gesture
    /// and scroll values, and deletions (which drop the view's entries).
    pub fn apply(&mut self, item: &MountItem) {
        match item {
            MountItem::Animation(op) => self.graph.apply(op.clone(), &mut self.finished),
            MountItem::ComponentPropSlots { id, names } => {
                self.component_slots.insert(*id, names.clone());
                if self.bindings.contains_key(id) {
                    self.dirty_component_views.insert(*id);
                }
            }
            MountItem::AnimationBindings { id, bindings } => {
                // An unbound slot is written again once bound again.
                self.component_values.retain(|&(view, slot), _| {
                    view != *id
                        || bindings
                            .iter()
                            .any(|(p, _)| *p == AnimationProp::ComponentSlot(slot))
                });
                let old = self.bindings.remove(id);
                if let Some(ref prev) = old {
                    self.unlink_view_nodes(*id, prev);
                }
                if bindings.is_empty() {
                    self.dirty_views.remove(id);
                    self.dirty_component_views.remove(id);
                    if old.is_some() && !self.cleared.contains(id) {
                        self.cleared.push(*id);
                    }
                } else {
                    self.cleared.retain(|v| v != id);
                    self.link_view_nodes(*id, bindings);
                    let has_component = bindings
                        .iter()
                        .any(|(p, _)| matches!(p, AnimationProp::ComponentSlot(_)));
                    self.bindings.insert(*id, bindings.clone());
                    self.dirty_views.insert(*id);
                    if has_component {
                        self.dirty_component_views.insert(*id);
                    }
                }
            }
            MountItem::Create { id, .. }
            | MountItem::ViewStyle { id, .. }
            | MountItem::Canvas { id, .. }
            | MountItem::Shader { id, .. } => {
                if self.bindings.contains_key(id) {
                    self.dirty_views.insert(*id);
                }
            }
            MountItem::GpuView { id, .. } => {
                if self.bindings.contains_key(id) {
                    self.dirty_views.insert(*id);
                    if self.component_slots.contains_key(id) {
                        self.dirty_component_views.insert(*id);
                    }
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
                let animated = cells.iter().any(|c| c.offset.is_some());
                let at = self.sticky.iter().position(|v| v == id);
                match (animated, at) {
                    (true, None) => self.sticky.push(*id),
                    (false, Some(i)) => {
                        self.sticky.swap_remove(i);
                    }
                    _ => {}
                }
            }
            MountItem::Delete { id } => {
                self.component_slots.remove(id);
                self.component_values.retain(|&(view, _), _| view != *id);
                if let Some(old) = self.bindings.remove(id) {
                    self.unlink_view_nodes(*id, &old);
                }
                self.dirty_views.remove(id);
                self.dirty_component_views.remove(id);
                self.cleared.retain(|v| v != id);
                self.gestures.remove(id);
                self.scrolls.remove(id);
                self.pulls.remove(id);
                self.sticky.retain(|v| v != id);
            }
            _ => {}
        }
    }

    /// Advances the graph to `now` (the graph's clock); true while it
    /// animates.
    pub fn tick(&mut self, now: f64) -> bool {
        self.graph.tick(now, &mut self.finished)
    }

    /// [`Animator::tick`] for a display frame ([`Graph::tick_frame`]): an
    /// animation whose first step was followed by a long hold of the UI
    /// thread counts from this frame. Deadline ticks without frames use
    /// [`Animator::tick`].
    pub fn tick_frame(&mut self, now: f64) -> bool {
        self.graph.tick_frame(now, &mut self.finished)
    }

    /// The scroll views whose sticky cells stick an animated value further
    /// from the viewport's start: pin them again after writing a frame.
    pub fn sticky_views(&self) -> &[u32] {
        &self.sticky
    }

    /// The value of node `node` now (a sticky cell's offset; 0 for a node
    /// it does not know).
    pub fn value(&self, node: NodeId) -> f32 {
        self.graph.eval(node).number()
    }

    /// True while a driver of the graph runs.
    pub fn animating(&self) -> bool {
        self.graph.is_animating()
    }

    /// When the graph should be ticked next for an animation that ends by
    /// itself to end on time without frames ([`Graph::deadline`]).
    pub fn deadline(&self, now: f64) -> Option<f64> {
        self.graph.deadline(now)
    }

    /// The highest frame rate the graph's running animations need
    /// ([`Graph::frame_rate`]): `None`, the screen's highest.
    pub fn frame_rate(&self) -> Option<f32> {
        self.graph.frame_rate()
    }

    /// True while an animation that ends by itself runs, not one looping
    /// forever ([`Graph::is_finishing`]): what a test's step waits for.
    pub fn finishing(&self) -> bool {
        self.graph.is_finishing()
    }

    /// A scroll view moved to `offset`: feeds its scroll value. False if no
    /// value is bound to it.
    pub fn scrolled(&mut self, id: u32, offset: Point<Points>) -> bool {
        let Some(&(node, horizontal)) = self.scrolls.get(&id) else {
            return false;
        };
        let value = if horizontal { offset.x } else { offset.y };
        self.graph.set(node, value.0, &mut self.finished);
        true
    }

    /// A vertical scroll view is pulled `distance` past its top (0 when
    /// not): feeds its pull value. False if no value is bound to it.
    pub fn pulled(&mut self, id: u32, distance: Points) -> bool {
        let Some(&node) = self.pulls.get(&id) else {
            return false;
        };
        self.graph
            .set(node, distance.0.max(0.0), &mut self.finished);
        true
    }

    /// Scroll view `id` came to rest (its drag and momentum ended): the
    /// snapping `diffClamp`s that follow its scroll value settle
    /// ([`super::Graph::settle`]). True if one starts moving: the platform
    /// runs its frames.
    pub fn scroll_ended(&mut self, id: u32) -> bool {
        let Some(&(node, _)) = self.scrolls.get(&id) else {
            return false;
        };
        self.graph.settle(node)
    }

    /// A drag began: grabbing an animating value stops it where it is.
    pub fn pan_began(&mut self, id: u32) {
        let graph = &self.graph;
        if let Some(g) = self.gestures.get_mut(&id) {
            g.start[0] = g.values.pan_x.and_then(|n| graph.value(n)).unwrap_or(0.0);
            g.start[1] = g.values.pan_y.and_then(|n| graph.value(n)).unwrap_or(0.0);
        }
    }

    /// The drag moved by `translation` since it began.
    pub fn pan_moved(&mut self, id: u32, translation: Point<Points>) {
        let Some(g) = self.gestures.get(&id) else {
            return;
        };
        let (x, y, start) = (g.values.pan_x, g.values.pan_y, g.start);
        if let Some(n) = x {
            self.graph
                .set(n, start[0] + translation.x.0, &mut self.finished);
        }
        if let Some(n) = y {
            self.graph
                .set(n, start[1] + translation.y.0, &mut self.finished);
        }
    }

    /// The values the drag on `id` moves (`pan.x`, `pan.y`).
    pub fn pan_values(&self, id: u32) -> (Option<f32>, Option<f32>) {
        let Some(g) = self.gestures.get(&id) else {
            return (None, None);
        };
        (
            g.values.pan_x.and_then(|n| self.graph.value(n)),
            g.values.pan_y.and_then(|n| self.graph.value(n)),
        )
    }

    /// A pinch (`rotation` false) or two-finger rotation began.
    pub fn transform_began(&mut self, id: u32, rotation: bool) {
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
    pub fn transform_moved(&mut self, id: u32, rotation: bool, amount: f32) {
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

    /// Evaluates every bound property: for each view `find` knows, `set`
    /// gets its values and the values of its canvas slots. Views whose
    /// bindings became empty since the last write receive
    /// [`AnimValues::default`] once so backends drop stale values.
    ///
    /// Prefer [`Animator::write_dirty`] on frame loops that retain previous
    /// view values and only need updates for views whose bindings changed.
    pub fn write<V>(
        &mut self,
        mut find: impl FnMut(u32) -> Option<V>,
        mut set: impl FnMut(V, AnimValues, &[(u16, AnimationValue)]),
    ) {
        self.sync_dirty();
        for id in self.cleared.drain(..) {
            if let Some(view) = find(id) {
                set(view, AnimValues::default(), &[]);
            }
        }
        let canvas = &mut self.canvas_args;
        for (&id, bindings) in &self.bindings {
            let Some(view) = find(id) else {
                continue;
            };
            self.dirty_views.remove(&id);
            let values = eval_bindings(&self.graph, bindings, canvas);
            set(view, values, canvas);
        }
    }

    /// Evaluates every bound property whose value or binding changed since the
    /// last write: for each affected view `find` knows, `set` gets its values
    /// and the values of its canvas slots. Views whose bindings became empty
    /// since the last write receive [`AnimValues::default`] once so backends
    /// drop stale values.
    pub fn write_dirty<V>(
        &mut self,
        mut find: impl FnMut(u32) -> Option<V>,
        mut set: impl FnMut(V, AnimValues, &[(u16, AnimationValue)]),
    ) {
        self.sync_dirty();
        for id in self.cleared.drain(..) {
            if let Some(view) = find(id) {
                set(view, AnimValues::default(), &[]);
            }
        }
        self.scratch_views.clear();
        self.scratch_views.extend(self.dirty_views.drain());
        let canvas = &mut self.canvas_args;
        for i in 0..self.scratch_views.len() {
            let id = self.scratch_views[i];
            let Some(bindings) = self.bindings.get(&id) else {
                continue;
            };
            let Some(view) = find(id) else {
                // View not mounted yet: keep it dirty for the next write.
                self.dirty_views.insert(id);
                continue;
            };
            let values = eval_bindings(&self.graph, bindings, canvas);
            set(view, values, canvas);
        }
        self.scratch_views.clear();
    }
}

impl Animator {
    /// Evaluates every bound native component prop: for each view `find`
    /// knows, `set` gets the slot's name and value, only when it changed
    /// since the last call (the components see one call per change).
    pub fn write_components<V: Copy>(
        &mut self,
        mut find: impl FnMut(u32) -> Option<V>,
        mut set: impl FnMut(V, &str, AnimatedPropValue),
    ) {
        self.sync_dirty();
        self.scratch_views.clear();
        self.scratch_views
            .extend(self.dirty_component_views.drain());
        for i in 0..self.scratch_views.len() {
            let id = self.scratch_views[i];
            let Some(bindings) = self.bindings.get(&id) else {
                continue;
            };
            let Some(names) = self.component_slots.get(&id) else {
                continue;
            };
            let mut pending = false;
            for &(prop, node) in bindings {
                let AnimationProp::ComponentSlot(slot) = prop else {
                    continue;
                };
                let Some(name) = names.get(slot as usize) else {
                    continue;
                };
                let value = AnimatedPropValue::from(self.graph.eval(node));
                if self.component_values.get(&(id, slot)) == Some(&value) {
                    continue;
                }
                let Some(view) = find(id) else {
                    pending = true;
                    continue;
                };
                self.component_values.insert((id, slot), value);
                set(view, name, value);
            }
            if pending {
                self.dirty_component_views.insert(id);
            }
        }
        self.scratch_views.clear();
    }
}

fn eval_bindings(
    graph: &Graph,
    bindings: &[(AnimationProp, NodeId)],
    canvas: &mut Vec<(u16, AnimationValue)>,
) -> AnimValues {
    let mut values = AnimValues::default();
    canvas.clear();
    for &(prop, node) in bindings {
        let value = graph.eval(node);
        match prop {
            AnimationProp::Opacity => values.opacity = Some(value.number()),
            AnimationProp::BackgroundColor => values.background = Some(color(value)),
            AnimationProp::BorderColor => values.border_color = Some(color(value)),
            AnimationProp::Color => values.color = Some(color(value)),
            AnimationProp::Transform(i) => {
                if let Some(t) = values.transform.get_mut(i as usize) {
                    *t = Some(value.number());
                }
            }
            AnimationProp::CanvasArg(k) => canvas.push((k, value)),
            // The scroll view's (`sticky_views`), never bound.
            AnimationProp::StickyTop | AnimationProp::StickyLeft => {}
            // The component's (`write_components`).
            AnimationProp::ComponentSlot(_) => {}
        }
    }
    values
}

/// A bound color: animated colors are `0xRRGGBBAA` values.
fn color(value: AnimationValue) -> Color {
    match value {
        AnimationValue::Color(c) => Color(c),
        other => Color(other.number() as u32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        StickyCell,
        animation::AnimationOp,
        geometry::{Points, point, px},
    };

    fn component_writes(a: &mut Animator) -> Vec<(u32, String, AnimatedPropValue)> {
        let mut out = Vec::new();
        a.write_components(Some, |id, name, value| {
            out.push((id, name.to_string(), value))
        });
        out
    }

    fn bound_component(a: &mut Animator, value: f32) {
        a.apply(&MountItem::Animation(AnimationOp::CreateValue {
            node: 2,
            value,
        }));
        a.apply(&MountItem::ComponentPropSlots {
            id: 4,
            names: vec!["progress".into()],
        });
        a.apply(&MountItem::AnimationBindings {
            id: 4,
            bindings: vec![(AnimationProp::ComponentSlot(0), 2)],
        });
    }

    #[test]
    fn component_values_written_once_per_change() {
        let mut a = Animator::default();
        bound_component(&mut a, 0.25);
        assert_eq!(
            component_writes(&mut a),
            vec![(4, "progress".to_string(), AnimatedPropValue::Number(0.25))]
        );
        // Unchanged: nothing.
        assert!(component_writes(&mut a).is_empty());
        a.apply(&MountItem::Animation(AnimationOp::Set {
            node: 2,
            value: 0.5,
        }));
        assert_eq!(
            component_writes(&mut a),
            vec![(4, "progress".to_string(), AnimatedPropValue::Number(0.5))]
        );
    }

    #[test]
    fn component_color_is_argb() {
        assert_eq!(
            AnimatedPropValue::from(AnimationValue::Color(0x1122_3344)),
            AnimatedPropValue::Color(0x4411_2233)
        );
        assert_eq!(
            AnimatedPropValue::from(AnimationValue::Number(0.5)),
            AnimatedPropValue::Number(0.5)
        );
    }

    #[test]
    fn deleted_component_slots_are_dropped() {
        let mut a = Animator::default();
        bound_component(&mut a, 0.25);
        component_writes(&mut a);
        a.apply(&MountItem::Delete { id: 4 });
        assert!(component_writes(&mut a).is_empty());
        // A view made again with that id starts over.
        bound_component(&mut a, 0.25);
        assert_eq!(component_writes(&mut a).len(), 1);
    }

    #[test]
    fn rebound_component_prop_is_written_again() {
        let mut a = Animator::default();
        bound_component(&mut a, 0.25);
        component_writes(&mut a);
        a.apply(&MountItem::AnimationBindings {
            id: 4,
            bindings: vec![],
        });
        a.apply(&MountItem::AnimationBindings {
            id: 4,
            bindings: vec![(AnimationProp::ComponentSlot(0), 2)],
        });
        assert_eq!(component_writes(&mut a).len(), 1);
    }

    #[test]
    fn sticky_views_with_animated_offsets_are_pinned_on_frames() {
        let mut a = Animator::default();
        a.apply(&MountItem::Animation(AnimationOp::CreateValue {
            node: 2,
            value: 56.0,
        }));
        let cell = |offset| StickyCell {
            cell: 9,
            start: Points(0.0),
            end: Points(100.0),
            offset,
        };
        a.apply(&MountItem::StickyCells {
            id: 4,
            cells: vec![cell(Some(2))],
        });
        assert_eq!(a.sticky_views(), [4]);
        assert_eq!(a.value(2), 56.0);
        // Its scroll value moves the offset.
        a.apply(&MountItem::ScrollConfig {
            id: 4,
            horizontal: false,
            scrollbar_visible: true,
            replaced: false,
            scroll_value: Some(2),
            pull_value: None,
            keyboard_dismiss: Default::default(),
            mirrored: false,
        });
        a.scrolled(4, point(px(0.0), px(12.0)));
        assert_eq!(a.value(2), 12.0);
        // No animated offset any more.
        a.apply(&MountItem::StickyCells {
            id: 4,
            cells: vec![cell(None)],
        });
        assert!(a.sticky_views().is_empty());
    }

    #[test]
    fn a_scroll_view_at_rest_settles_the_values_that_follow_it() {
        let mut a = Animator::default();
        a.apply(&MountItem::Animation(AnimationOp::CreateValue {
            node: 2,
            value: 0.0,
        }));
        a.apply(&MountItem::Animation(AnimationOp::CreateDiffClamp {
            node: 3,
            input: 2,
            min: crate::animation::Operand::Const(0.0),
            max: crate::animation::Operand::Const(50.0),
            snap: true,
        }));
        a.apply(&MountItem::ScrollConfig {
            id: 4,
            horizontal: false,
            scrollbar_visible: true,
            replaced: false,
            scroll_value: Some(2),
            pull_value: None,
            keyboard_dismiss: Default::default(),
            mirrored: false,
        });
        for y in [0.0, 200.0, 190.0] {
            a.scrolled(
                4,
                crate::geometry::point(crate::Points(0.0), crate::Points(y)),
            );
            a.graph.eval(3);
        }
        // Another scroll view's end settles nothing.
        assert!(!a.scroll_ended(5));
        assert!(a.scroll_ended(4));
        assert!(a.animating());
        a.tick(1.0);
        a.tick(1.3);
        assert_eq!(a.graph.eval(3).number(), 50.0);
        assert!(!a.animating());
    }

    #[test]
    fn clearing_animation_bindings_resets_view_values_once() {
        let mut a = Animator::default();
        a.apply(&MountItem::Animation(AnimationOp::CreateValue {
            node: 1,
            value: 0.4,
        }));
        a.apply(&MountItem::Animation(AnimationOp::CreateValue {
            node: 2,
            value: 0.0,
        }));
        a.apply(&MountItem::AnimationBindings {
            id: 7,
            bindings: vec![
                (AnimationProp::Opacity, 1),
                (AnimationProp::Transform(0), 2),
            ],
        });

        let writes = |a: &mut Animator| {
            let mut out = Vec::new();
            a.write(Some, |id, values, canvas| {
                assert!(canvas.is_empty());
                out.push((id, values));
            });
            out
        };

        let first = writes(&mut a);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].0, 7);
        assert_eq!(first[0].1.opacity, Some(0.4));
        assert_eq!(first[0].1.transform[0], Some(0.0));

        // Unbinding clears the view's animated values on the next write only.
        a.apply(&MountItem::AnimationBindings {
            id: 7,
            bindings: vec![],
        });
        assert_eq!(writes(&mut a), vec![(7, AnimValues::default())]);
        assert!(writes(&mut a).is_empty());

        // Clearing a view that had no bindings emits nothing.
        a.apply(&MountItem::AnimationBindings {
            id: 8,
            bindings: vec![],
        });
        assert!(writes(&mut a).is_empty());
    }

    #[test]
    fn rebinding_or_deleting_before_write_drops_pending_clear() {
        let mut a = Animator::default();
        a.apply(&MountItem::Animation(AnimationOp::CreateValue {
            node: 1,
            value: 0.5,
        }));
        a.apply(&MountItem::AnimationBindings {
            id: 7,
            bindings: vec![(AnimationProp::Opacity, 1)],
        });
        a.apply(&MountItem::AnimationBindings {
            id: 7,
            bindings: vec![],
        });
        a.apply(&MountItem::AnimationBindings {
            id: 7,
            bindings: vec![(AnimationProp::Opacity, 1)],
        });
        let mut out = Vec::new();
        a.write(Some, |id, values, _| out.push((id, values)));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1.opacity, Some(0.5));

        // Clearing then deleting before write skips writing the deleted view.
        a.apply(&MountItem::AnimationBindings {
            id: 7,
            bindings: vec![],
        });
        a.apply(&MountItem::Delete { id: 7 });
        out.clear();
        a.write(Some, |id, values, _| out.push((id, values)));
        assert!(out.is_empty());
    }

    #[test]
    fn write_dirty_emits_only_dirty_views_and_respects_restyle_and_late_mount() {
        let mut a = Animator::default();
        for i in 1..=20u32 {
            a.apply(&MountItem::Animation(AnimationOp::CreateValue {
                node: i,
                value: i as f32 * 0.05,
            }));
            a.apply(&MountItem::AnimationBindings {
                id: 100 + i,
                bindings: vec![(AnimationProp::Opacity, i)],
            });
        }

        // Simulate view 105 not mounted yet on the first write.
        let mut written = Vec::new();
        a.write_dirty(
            |id| (id != 105).then_some(id),
            |id, values, _| written.push((id, values)),
        );
        assert_eq!(written.len(), 19);

        // Once view 105 is mounted, only view 105 is written (idle 19 are skipped).
        written.clear();
        a.write_dirty(Some, |id, values, _| written.push((id, values)));
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].0, 105);
        assert_eq!(written[0].1.opacity, Some(0.25));

        // No changes: zero views written.
        written.clear();
        a.write_dirty(Some, |id, values, _| written.push((id, values)));
        assert!(written.is_empty());

        // Mutating only node 3 writes only view 103.
        a.apply(&MountItem::Animation(AnimationOp::Set {
            node: 3,
            value: 0.9,
        }));
        written.clear();
        a.write_dirty(Some, |id, values, _| written.push((id, values)));
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].0, 103);
        assert_eq!(written[0].1.opacity, Some(0.9));

        // Restyling idle view 110 re-emits only view 110.
        a.apply(&MountItem::ViewStyle {
            id: 110,
            style: Box::new(crate::ViewStyle::default()),
        });
        written.clear();
        a.write_dirty(Some, |id, values, _| written.push((id, values)));
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].0, 110);

        // Deleting a view cleans up its reverse-index edges.
        a.apply(&MountItem::Delete { id: 103 });
        assert!(!a.node_views.contains_key(&3));
        a.apply(&MountItem::Animation(AnimationOp::Set {
            node: 3,
            value: 0.1,
        }));
        written.clear();
        a.write_dirty(Some, |id, values, _| written.push((id, values)));
        assert!(written.is_empty());
    }

    #[test]
    fn write_emits_all_bound_views_on_repeated_calls_while_write_dirty_skips_idle() {
        let mut a = Animator::default();
        a.apply(&MountItem::Animation(AnimationOp::CreateValue {
            node: 1,
            value: 0.25,
        }));
        a.apply(&MountItem::Animation(AnimationOp::CreateValue {
            node: 2,
            value: 0.75,
        }));
        a.apply(&MountItem::AnimationBindings {
            id: 10,
            bindings: vec![(AnimationProp::Opacity, 1)],
        });
        a.apply(&MountItem::AnimationBindings {
            id: 20,
            bindings: vec![(AnimationProp::Opacity, 2)],
        });

        let collect = |a: &mut Animator, dirty_only: bool| {
            let mut out = Vec::new();
            if dirty_only {
                a.write_dirty(Some, |id, values, _| out.push((id, values.opacity)));
            } else {
                a.write(Some, |id, values, _| out.push((id, values.opacity)));
            }
            out.sort_by_key(|&(id, _)| id);
            out
        };

        // Repeated full `write` calls without ticks or mutations still emit every bound view.
        let expected = vec![(10, Some(0.25)), (20, Some(0.75))];
        assert_eq!(collect(&mut a, false), expected);
        assert_eq!(collect(&mut a, false), expected);

        // After `write` emitted every view, `write_dirty` skips idle views.
        assert!(collect(&mut a, true).is_empty());

        // On a fresh animator, `write_dirty` emits both once, 0 on idle second call,
        // and only the changed view when 1 input changes.
        let mut b = Animator::default();
        b.apply(&MountItem::Animation(AnimationOp::CreateValue {
            node: 1,
            value: 0.25,
        }));
        b.apply(&MountItem::Animation(AnimationOp::CreateValue {
            node: 2,
            value: 0.75,
        }));
        b.apply(&MountItem::AnimationBindings {
            id: 10,
            bindings: vec![(AnimationProp::Opacity, 1)],
        });
        b.apply(&MountItem::AnimationBindings {
            id: 20,
            bindings: vec![(AnimationProp::Opacity, 2)],
        });
        assert_eq!(collect(&mut b, true), expected);
        assert!(collect(&mut b, true).is_empty());

        b.apply(&MountItem::Animation(AnimationOp::Set {
            node: 1,
            value: 0.5,
        }));
        assert_eq!(collect(&mut b, true), vec![(10, Some(0.5))]);
        assert!(collect(&mut b, true).is_empty());

        // Full `write` still emits all bound views, including idle view 20.
        assert_eq!(
            collect(&mut b, false),
            vec![(10, Some(0.5)), (20, Some(0.75))]
        );

        // An unmounted view skipped by `write` stays dirty for a subsequent `write_dirty`.
        b.apply(&MountItem::Animation(AnimationOp::Set {
            node: 2,
            value: 0.9,
        }));
        let mut partial = Vec::new();
        b.write(
            |id| (id != 20).then_some(id),
            |id, values, _| partial.push((id, values.opacity)),
        );
        assert_eq!(partial, vec![(10, Some(0.5))]);
        assert_eq!(collect(&mut b, true), vec![(20, Some(0.9))]);
    }

    #[test]
    fn write_and_write_components_preserve_each_others_dirty_notifications() {
        let mut a = Animator::default();
        a.apply(&MountItem::Animation(AnimationOp::CreateValue {
            node: 1,
            value: 0.2,
        }));
        a.apply(&MountItem::ComponentPropSlots {
            id: 10,
            names: vec!["progress".into()],
        });
        a.apply(&MountItem::AnimationBindings {
            id: 10,
            bindings: vec![
                (AnimationProp::Opacity, 1),
                (AnimationProp::ComponentSlot(0), 1),
            ],
        });

        // Calling `write_dirty` first must not drop pending `write_components`.
        let mut view_writes = 0;
        a.write_dirty(Some, |_, _, _| view_writes += 1);
        assert_eq!(view_writes, 1);
        assert_eq!(
            component_writes(&mut a),
            vec![(
                10,
                "progress".to_string(),
                AnimatedPropValue::Number(0.2_f32 as f64)
            )]
        );

        // Calling `write_components` first must not drop pending `write_dirty`.
        a.apply(&MountItem::Animation(AnimationOp::Set {
            node: 1,
            value: 0.8,
        }));
        assert_eq!(
            component_writes(&mut a),
            vec![(
                10,
                "progress".to_string(),
                AnimatedPropValue::Number(0.8_f32 as f64)
            )]
        );
        view_writes = 0;
        a.write_dirty(Some, |_, values, _| {
            assert_eq!(values.opacity, Some(0.8));
            view_writes += 1;
        });
        assert_eq!(view_writes, 1);

        // Late-mounted component (`find` initially `None`) stays pending until mounted.
        a.apply(&MountItem::Animation(AnimationOp::Set {
            node: 1,
            value: 0.9,
        }));
        let mut late = Vec::new();
        a.write_components(
            |_| Option::<u32>::None,
            |id, n, v| late.push((id, n.to_string(), v)),
        );
        assert!(late.is_empty());
        assert_eq!(
            component_writes(&mut a),
            vec![(
                10,
                "progress".to_string(),
                AnimatedPropValue::Number(0.9_f32 as f64)
            )]
        );
    }
}
