//! Drag and drop inside the app ([`crate::drag`]), run by the core from the
//! surface's touches, as it runs overlays' presses outside: no platform
//! code takes part, so it behaves the same on every backend and headless.
//!
//! # Sources and destinations
//!
//! A view is a drag source while it has a value (`Prop::DragValue`): it
//! listens to touches ([`super::Node::mounted_events`]), so the platform
//! reports the touches on it. A view is a drop destination while it
//! listens to `onDrop` (kept in [`DragState::targets`] as `Op::Listen`
//! changes it); its `canDrop` (`Prop::CanDrop`) says which values it takes.
//! The destinations' events (`onDragEnter` to `onDrop`) are raised by the core:
//! they are never mounted.
//!
//! # A drag
//!
//! A press on a source (the innermost one on the finger's path) may become
//! a drag: a pointer's (a mouse, a touchpad, a pen) once it moves
//! [`DRAG_SLOP`] (on a desktop any press's), a finger's once it moves after
//! a long press, so a click
//! is still a press, a right click still opens a menu and a swipe still
//! scrolls. The drag then takes the gesture: the press under it ends with
//! no `onPress` ([`Core::cancel_press`]), a Rust responder lets go and the
//! native scroll views around stop taking it ([`super::touch::Side::Drag`]).
//!
//! Each destination of the source's root view is asked `canDrop` once per
//! drag, when the drag starts or when it comes into the tree during it (a
//! list's new rows): a Rust function at once, the app's JS function in the
//! next JS turn ([`Action::DropAnswer`]); until it answers it takes
//! nothing. That answer is a snapshot for the drag; everything else is
//! looked at again on every move and every tick, from the last layout:
//! whether it still listens to `onDrop`, is enabled, is in the drag's root
//! view and where it is. So a destination that moved, scrolled or went
//! away is never hit at a stale place, and the release drops on what is
//! under the pointer then. The innermost destination under the pointer that
//! takes the value gets the drag (of two unrelated ones, the smaller).
//!
//! The destination's `onDragOver` and `onDrop` give the pointer in it
//! ([`DragEvent::position`]): logical points from the top left corner of
//! its border box as laid out, scrolling counted, its transforms not.
//!
//! The drag ends on release (a drop when a destination is under the
//! pointer: its `onDrop`), on Escape (a
//! binding of the drag's window, as an overlay's `onCancel`), when the
//! system cancels the touch, or when the source goes away or stops being
//! one.
//!
//! # Scrolling
//!
//! About once a frame while it drags ([`TICK`]), the innermost scroll view
//! or list of the drag's root view under the pointer that can move toward
//! the edge the pointer is near takes a step
//! ([`crate::scroll::edge_speed`]), and the destination under the pointer
//! is looked at again. The scroll views are listed once per drag and again
//! only when nodes come or go, so a tick costs the scroll views and the
//! destinations, not the tree ([`Core::drag_tick`]). An inverted list is
//! left alone.
//!
//! # The preview
//!
//! A source's `dragPreview` is an overlay inside it (the core makes it for
//! JS's element, Rust's `drag_preview` puts one there), hidden until the
//! drag starts, then anchored at the pointer: its top left corner follows
//! it in the frame it moves. Without one, nothing follows the pointer.
//! `data-dragging` styles the source and `data-drag-over` the destination
//! under the pointer meanwhile, merged with what a component projects.

use std::time::Duration;

use rustc_hash::{FxHashMap, FxHashSet};

use super::{Core, Key, Kind, NO_KEY, measure::valid, touch::Side};
use crate::{
    Command, EventKind, EventPayload, NodeId, Op, PointerType, Prop, ROOT_ID, Tag, TextEngine,
    TouchEvent, TouchPhase, TouchPoint,
    drag::{self, CanDrop, DragEvent, DragValue},
    element::{
        JsEvent,
        task::{Action, Task, act_after, spawn_raw},
    },
    geometry::{Bounds, Point, Points, point},
    ops::OverlayProp,
    overlay::{Align, OverlayAnchor, Placement},
    props::PointerEvents,
};

/// How far a pointer moves on a drag source before it drags it.
pub(super) const DRAG_SLOP: f32 = 4.0;

/// How often a drag looks again at what is under the pointer and steps the
/// scroll view near whose edge it is: about a frame.
pub(super) const TICK: Duration = Duration::from_millis(16);

/// The `data-*` attribute of a source while it is dragged.
const DRAGGING: &str = "dragging";
/// The `data-*` attribute of the destination a drag is over.
const DRAG_OVER: &str = "drag-over";

/// The events the core raises for drags: never mounted.
pub(super) const DRAG_EVENTS: [EventKind; 4] = [
    EventKind::DragEnter,
    EventKind::DragOver,
    EventKind::DragLeave,
    EventKind::Drop,
];

/// The surface's sources, destinations and drag.
#[derive(Default)]
pub(super) struct DragState {
    /// The sources' values.
    sources: FxHashMap<NodeId, DragValue>,
    /// What the core made for the sources' `dragPreview` elements.
    previews: FxHashMap<NodeId, MadePreview>,
    /// The destinations' `canDrop`.
    can_drop: FxHashMap<NodeId, CanDrop>,
    /// The destinations: the views listening to `onDrop`.
    targets: FxHashSet<NodeId>,
    /// A press on a source that may become a drag.
    pending: Option<Pending>,
    /// The drag going on.
    active: Option<Box<Drag>>,
    /// Drags started, to tell their answers and ticks apart.
    sessions: u64,
}

impl DragState {
    /// Nothing to drag, nothing dragged.
    pub(super) fn is_idle(&self) -> bool {
        self.sources.is_empty() && self.active.is_none()
    }

    /// The drag going on, by its session.
    #[cfg(test)]
    pub(super) fn session(&self) -> Option<u64> {
        self.active.as_ref().map(|d| d.session)
    }

    /// The view the drag going on started from.
    pub(super) fn source(&self) -> Option<NodeId> {
        self.active.as_ref().map(|d| d.source)
    }

    /// The window whose Escape cancels the drag going on.
    pub(super) fn escape_window(&self) -> Option<NodeId> {
        self.active.as_ref().map(|d| d.window)
    }
}

/// The nodes the core made for a source's `dragPreview`.
#[derive(Debug, Clone, Copy)]
struct MadePreview {
    /// The overlay, a child of the source.
    overlay: NodeId,
    /// The element shown, inside it (JS's).
    content: NodeId,
}

struct Pending {
    source: NodeId,
    finger: u32,
    from: Point<Points>,
    since: crate::time::Instant,
    pointer: PointerType,
}

struct Drag {
    session: u64,
    source: NodeId,
    finger: u32,
    /// The root view the source is in: destinations in another take
    /// nothing, and the pointer is in its coordinates.
    root: Key,
    /// The window whose Escape cancels it.
    window: NodeId,
    value: DragValue,
    pointer: Point<Points>,
    /// The destination under the pointer that takes the value, and where
    /// the pointer was in it as last told (`onDragOver`).
    over: Option<(NodeId, Point<Points>)>,
    /// Each destination asked: the number of the asking, and whether it
    /// takes the value (`None`: its JS function has not answered yet).
    answers: FxHashMap<NodeId, (u32, Option<bool>)>,
    /// Askings so far: an answer to one asked again since is dropped.
    asked: u32,
    /// The scroll views and lists of the tree, and how many nodes the tree
    /// had when they were listed.
    scrollers: Vec<NodeId>,
    listed_at: usize,
    /// The next tick.
    ticker: Option<Task<()>>,
}

impl<M: TextEngine> Core<M> {
    /// A touch event of the surface: a press on a source may become a
    /// drag, and the drag going on follows its finger.
    pub(super) fn drag_touches(&mut self, touch: &TouchEvent) {
        if self.drag.is_idle() {
            return;
        }
        match touch.phase {
            TouchPhase::Start => {
                if self.drag.active.is_some() {
                    return;
                }
                // One finger, the first: a second one is no drag.
                let mut changed = touch.points.iter().filter(|p| p.changed);
                let (Some(p), None) = (changed.next(), changed.next()) else {
                    self.drag.pending = None;
                    return;
                };
                if touch.points.len() > 1 {
                    self.drag.pending = None;
                    return;
                }
                let source = p
                    .path
                    .iter()
                    .copied()
                    .find(|id| self.drag.sources.contains_key(id));
                self.drag.pending =
                    source
                        .filter(|&id| self.enabled_view(id).is_some())
                        .map(|source| Pending {
                            source,
                            finger: p.id,
                            from: p.page,
                            since: crate::time::now(),
                            pointer: p.pointer_type,
                        });
            }
            TouchPhase::Move => {
                if let Some(finger) = self.drag.active.as_ref().map(|d| d.finger) {
                    if let Some(p) = touch.points.iter().find(|p| p.id == finger && p.changed) {
                        self.drag_move(p.page);
                    }
                    return;
                }
                let Some(pending) = &self.drag.pending else {
                    return;
                };
                let Some(p) = touch.points.iter().find(|p| p.id == pending.finger) else {
                    return;
                };
                let moved = (p.page.x - pending.from.x)
                    .0
                    .hypot((p.page.y - pending.from.y).0);
                if moved < DRAG_SLOP {
                    return;
                }
                let pending = self.drag.pending.take().expect("pending");
                let held = crate::time::now().saturating_duration_since(pending.since)
                    >= Duration::from_millis(crate::input::LONG_PRESS as u64);
                // A finger moving at once swipes: the scroll view takes it.
                // On a desktop any press drags past the slop, as a mouse's.
                let desktop =
                    (self.components.environment.idiom).desktop_on(self.components.environment.os);
                if pending.pointer == PointerType::Touch && !held && !desktop {
                    return;
                }
                self.start_drag(pending, p, touch);
            }
            TouchPhase::End | TouchPhase::Cancel => {
                let lifted = |finger: u32| touch.points.iter().any(|p| p.changed && p.id == finger);
                if self.drag.pending.as_ref().is_some_and(|p| lifted(p.finger)) {
                    self.drag.pending = None;
                }
                let Some(finger) = self.drag.active.as_ref().map(|d| d.finger) else {
                    return;
                };
                let Some(p) = touch.points.iter().find(|p| p.changed && p.id == finger) else {
                    return;
                };
                if touch.phase == TouchPhase::Cancel {
                    self.end_drag();
                } else {
                    self.drop_at(p.page);
                }
            }
        }
    }

    /// View `id`'s key, when it exists and is not disabled.
    fn enabled_view(&self, id: NodeId) -> Option<Key> {
        let key = self.key(id).ok()?;
        (self.nodes[key as usize].states & crate::tailwind::state::DISABLED == 0).then_some(key)
    }

    fn start_drag(&mut self, pending: Pending, about: &TouchPoint, touch: &TouchEvent) {
        let source = pending.source;
        let Some(key) = self.enabled_view(source) else {
            return;
        };
        let Some(value) = self.drag.sources.get(&source).cloned() else {
            return;
        };
        self.drag.sessions += 1;
        let session = self.drag.sessions;
        let at = about.page;
        // The drag takes the gesture: the press under it ends without its
        // `onPress`, a component's responder lets go, and the native
        // scroll views around stop taking it.
        self.cancel_press(source);
        self.yield_responder(about, touch);
        self.block_native(Side::Drag, Some(source));
        self.drag.active = Some(Box::new(Drag {
            session,
            source,
            finger: pending.finger,
            root: self.root_view_of(key),
            window: self.window_of(key),
            value: value.clone(),
            pointer: at,
            over: None,
            answers: FxHashMap::default(),
            asked: 0,
            scrollers: Vec::new(),
            listed_at: usize::MAX,
            ticker: None,
        }));
        self.set_drag_flag(key, DRAGGING, true);
        self.show_drag_preview(source, Some(at));
        // Escape cancels it.
        self.components.executor.keys.borrow_mut().changed = true;
        self.schedule_drag_tick(session);
        self.resolve_drag();
    }

    /// The pointer of the drag moved to `at`.
    fn drag_move(&mut self, at: Point<Points>) {
        let Some(drag) = self.drag.active.as_mut() else {
            return;
        };
        if drag.pointer == at {
            return;
        }
        drag.pointer = at;
        let source = drag.source;
        self.show_drag_preview(source, Some(at));
        self.resolve_drag();
    }

    /// The release at `at`: a drop on the destination under it, if any.
    fn drop_at(&mut self, at: Point<Points>) {
        self.drag_move(at);
        // Looked at again from the last layout, whatever the last move found.
        self.resolve_drag();
        let Some(drag) = self.drag.active.as_ref() else {
            return;
        };
        let value = drag.value.clone();
        let over = drag.over.map(|(id, _)| id);
        let hit = over.and_then(|id| Some((id, self.drop_bounds(id, drag.root)?)));
        match hit {
            Some((target, bounds)) => {
                let event = DragEvent::new(value).at(
                    point(at.x - bounds.origin.x, at.y - bounds.origin.y),
                    bounds.size,
                );
                if let Some(drag) = self.drag.active.as_mut() {
                    drag.over = None;
                }
                if let Ok(key) = self.key(target) {
                    self.set_drag_flag(key, DRAG_OVER, false);
                }
                self.raise_drag(target, EventKind::Drop, event);
                self.end_drag();
            }
            None => self.end_drag(),
        }
    }

    /// Ends the drag going on: dropped, or not (released where nothing
    /// takes it, Escape, the touch cancelled, the source no longer one).
    fn end_drag(&mut self) {
        let Some(drag) = self.drag.active.take() else {
            return;
        };
        if let Some((over, _)) = drag.over
            && let Ok(key) = self.key(over)
        {
            self.set_drag_flag(key, DRAG_OVER, false);
            self.raise_drag(over, EventKind::DragLeave, DragEvent::new(drag.value));
        }
        if let Ok(key) = self.key(drag.source) {
            self.set_drag_flag(key, DRAGGING, false);
        }
        self.show_drag_preview(drag.source, None);
        self.block_native(Side::Drag, None);
        self.components.executor.keys.borrow_mut().changed = true;
    }

    /// Escape in `window`: cancels the drag going on there (true).
    pub(super) fn cancel_drag_in(&mut self, window: NodeId) -> bool {
        if self.drag.escape_window() != Some(window) {
            return false;
        }
        self.end_drag();
        true
    }

    /// Raises `kind` on view `id` with `event`, when it listens.
    fn raise_drag(&mut self, id: NodeId, kind: EventKind, event: DragEvent) {
        let listens = self
            .key(id)
            .is_ok_and(|key| self.nodes[key as usize].events.contains(kind));
        if listens {
            self.events.push(JsEvent::Event(
                id,
                kind,
                EventPayload::Drag(Box::new(event)),
            ));
        }
    }

    /// Finds the destination under the pointer that takes the value (asking
    /// the destinations not asked yet), and tells the destinations it left
    /// and came to, and where the pointer is in it.
    fn resolve_drag(&mut self) {
        let Some(drag) = self.drag.active.as_deref() else {
            return;
        };
        let unasked: Vec<NodeId> = self
            .drag
            .targets
            .iter()
            .copied()
            .filter(|id| !drag.answers.contains_key(id))
            .collect();
        for id in unasked {
            self.ask_can_drop(id);
        }
        let Some(drag) = self.drag.active.as_deref() else {
            return;
        };
        let (at, root) = (drag.pointer, drag.root);
        let area = |b: &Bounds<Points>| b.size.width.0 * b.size.height.0;
        let mut best: Option<(Key, NodeId, Bounds<Points>)> = None;
        for (&id, &(_, takes)) in &drag.answers {
            if takes != Some(true) {
                continue;
            }
            let Some((key, bounds)) = self.drop_hit(id, root, at) else {
                continue;
            };
            best = match best {
                // The innermost wins: one inside the best so far, else the
                // best so far when this one is around it.
                Some(b) if self.is_ancestor(b.0, key) => Some((key, id, bounds)),
                Some(b) if self.is_ancestor(key, b.0) => Some(b),
                Some(b) if (area(&bounds), id) < (area(&b.2), b.1) => Some((key, id, bounds)),
                Some(b) => Some(b),
                None => Some((key, id, bounds)),
            };
        }
        let now = best.map(|(_, id, bounds)| {
            (
                id,
                point(at.x - bounds.origin.x, at.y - bounds.origin.y),
                bounds,
            )
        });
        let value = drag.value.clone();
        let before = drag.over;
        if now.map(|n| n.0) != before.map(|b| b.0) {
            if let Some((old, _)) = before {
                if let Ok(key) = self.key(old) {
                    self.set_drag_flag(key, DRAG_OVER, false);
                }
                self.raise_drag(old, EventKind::DragLeave, DragEvent::new(value.clone()));
            }
            if let Some((new, ..)) = now {
                if let Ok(key) = self.key(new) {
                    self.set_drag_flag(key, DRAG_OVER, true);
                }
                self.raise_drag(new, EventKind::DragEnter, DragEvent::new(value.clone()));
            }
        }
        // Where the pointer is in it, when that changed: a tick that moved
        // nothing tells nothing.
        if let Some((id, position, bounds)) = now
            && before != Some((id, position))
        {
            self.raise_drag(
                id,
                EventKind::DragOver,
                DragEvent::new(value).at(position, bounds.size),
            );
        }
        if let Some(drag) = self.drag.active.as_mut() {
            drag.over = now.map(|(id, position, _)| (id, position));
        }
    }

    /// Destination `id`'s frame in root view `root`, when `at` is in it and
    /// it still is a destination: it listens to `onDrop`, is enabled and
    /// laid out in that root view.
    fn drop_hit(&self, id: NodeId, root: Key, at: Point<Points>) -> Option<(Key, Bounds<Points>)> {
        let key = self.enabled_view(id)?;
        if !self.nodes[key as usize].events.contains(EventKind::Drop) {
            return None;
        }
        let m = self.measure(id)?;
        let bounds = Bounds {
            origin: m.page,
            size: m.frame.size,
        };
        (bounds.contains(&at) && self.root_view_of(key) == root).then_some((key, bounds))
    }

    /// [`Self::drop_hit`]'s frame, wherever the pointer is.
    fn drop_bounds(&self, id: NodeId, root: Key) -> Option<Bounds<Points>> {
        let key = self.enabled_view(id)?;
        if !self.nodes[key as usize].events.contains(EventKind::Drop)
            || self.root_view_of(key) != root
        {
            return None;
        }
        let m = self.measure(id)?;
        Some(Bounds {
            origin: m.page,
            size: m.frame.size,
        })
    }

    /// Asks destination `id` whether it takes the drag's value, once per
    /// drag: one in another root view takes nothing.
    fn ask_can_drop(&mut self, id: NodeId) {
        let Some(drag) = self.drag.active.as_deref_mut() else {
            return;
        };
        drag.asked += 1;
        let (session, ask, value, root) = (drag.session, drag.asked, drag.value.clone(), drag.root);
        let in_root = self.key(id).is_ok_and(|key| self.root_view_of(key) == root);
        let answer = match (in_root, self.drag.can_drop.get(&id).cloned()) {
            (false, _) => Some(false),
            (true, None) => Some(true),
            (true, Some(can_drop)) => {
                let asked = {
                    let _entered = self.components.runtime.enter();
                    can_drop.ask(&value)
                };
                match asked {
                    drag::Answer::Now(takes) => Some(takes),
                    drag::Answer::Later(answer) => {
                        let executor = self.components.executor.clone();
                        let weak = std::rc::Rc::downgrade(&executor);
                        spawn_raw(
                            &executor,
                            ROOT_ID,
                            Box::pin(async move {
                                let takes = matches!(answer.await, Ok(true));
                                if let Some(executor) = weak.upgrade() {
                                    executor.act(Action::DropAnswer {
                                        session,
                                        target: id,
                                        ask,
                                        takes,
                                    });
                                }
                            }),
                        );
                        None
                    }
                }
            }
        };
        if let Some(drag) = self.drag.active.as_mut() {
            drag.answers.insert(id, (ask, answer));
        }
    }

    /// A destination's JS `canDrop` answered asking `ask` of drag
    /// `session`; an answer for a drag since ended, or for a destination
    /// asked again since (a list's cell bound to another row), is dropped.
    pub(super) fn drop_answered(&mut self, session: u64, target: NodeId, ask: u32, takes: bool) {
        let Some(drag) = self.drag.active.as_mut() else {
            return;
        };
        if drag.session != session {
            return;
        }
        match drag.answers.get_mut(&target) {
            Some(answer) if answer.0 == ask => answer.1 = Some(takes),
            _ => return,
        }
        self.resolve_drag();
    }

    /// List cell `cell` was bound to another row: the destinations in it
    /// are new ones for the drag, asked again, and the one the drag was
    /// over hears it leave (it shows another row now).
    pub(super) fn drag_cell_rebound(&mut self, cell: Key) {
        let Some(drag) = self.drag.active.as_deref() else {
            return;
        };
        let inside = |id: NodeId| self.key(id).is_ok_and(|key| self.is_within(key, cell));
        let stale: Vec<NodeId> = drag
            .answers
            .keys()
            .copied()
            .filter(|&id| inside(id))
            .collect();
        let over = drag.over.map(|(id, _)| id).filter(|&id| inside(id));
        let value = drag.value.clone();
        if let Some(drag) = self.drag.active.as_mut() {
            for id in &stale {
                drag.answers.remove(id);
            }
            if over.is_some() {
                drag.over = None;
            }
        }
        if let Some(over) = over {
            if let Ok(key) = self.key(over) {
                self.set_drag_flag(key, DRAG_OVER, false);
            }
            self.raise_drag(over, EventKind::DragLeave, DragEvent::new(value));
        }
    }

    fn schedule_drag_tick(&mut self, session: u64) {
        let executor = self.components.executor.clone();
        let task = act_after(&executor, ROOT_ID, TICK, Action::DragTick(session));
        if let Some(drag) = self.drag.active.as_mut() {
            drag.ticker = Some(task);
        }
    }

    /// About a frame of drag `session`: the scroll view near whose edge
    /// the pointer is steps toward it, and what is under the pointer is
    /// looked at again (the content may have moved under it).
    pub(super) fn drag_tick(&mut self, session: u64) {
        if self
            .drag
            .active
            .as_ref()
            .is_none_or(|d| d.session != session)
        {
            return;
        }
        if let Some((id, command)) = self.auto_scroll() {
            let _ = self.apply_op(Op::Command { id, command });
        }
        self.resolve_drag();
        self.schedule_drag_tick(session);
    }

    /// The step of the innermost scroll view or list of the drag's root
    /// view under the pointer that can move toward the edge the pointer is
    /// near: a `ScrollTo` from where it is headed. None away from the
    /// edges.
    fn auto_scroll(&mut self) -> Option<(NodeId, Command)> {
        use crate::scroll::{AUTOSCROLL_INNER_ZONE, edge_speed};
        let count = self.nodes.len();
        let drag = self.drag.active.as_deref()?;
        // Listed again only when nodes came or went.
        if drag.listed_at != count {
            let scrollers = self
                .nodes
                .iter()
                .filter(|(_, n)| matches!(n.kind, Kind::Scroll | Kind::List) && n.scroll.is_some())
                .map(|(_, n)| n.id)
                .collect();
            let drag = self.drag.active.as_deref_mut()?;
            drag.scrollers = scrollers;
            drag.listed_at = count;
        }
        let drag = self.drag.active.as_deref()?;
        let (at, root) = (drag.pointer, drag.root);
        let inside = |p: Points, start: Points, len: Points| p >= start && p <= start + len;
        // The scroll views under the pointer, deepest first.
        // Sorting by tree depth gives a total order where every descendant
        // strictly precedes its ancestors (unlike comparing `is_ancestor`,
        // which is only a partial order when unrelated containers overlap).
        let mut under: Vec<(Key, NodeId, Point<Points>, u32)> = drag
            .scrollers
            .iter()
            .filter_map(|&id| {
                let key = self.key(id).ok()?;
                let n = &self.nodes[key as usize];
                if !valid(&n.frame) || n.list.as_ref().is_some_and(|l| l.inverted) {
                    return None;
                }
                let m = self.measure(id)?;
                let size = n.frame.size;
                (inside(at.x, m.page.x, size.width)
                    && inside(at.y, m.page.y, size.height)
                    && self.root_view_of(key) == root)
                    .then(|| (key, id, m.page, self.tree_depth(key)))
            })
            .collect();
        under.sort_unstable_by_key(|&(_, id, _, depth)| (std::cmp::Reverse(depth), id));
        for (key, id, page, _) in under {
            let n = &self.nodes[key as usize];
            let Some(scroll) = n.scroll.as_deref() else {
                continue;
            };
            let viewport = n.frame.size;
            // Where it is headed: the last `ScrollTo` not applied yet.
            let offset = match &n.list {
                Some(list) => {
                    let along = if scroll.horizontal {
                        scroll.offset.0
                    } else {
                        scroll.offset.1
                    };
                    let shown = list.shown_offset(along);
                    if scroll.horizontal {
                        (shown, scroll.offset.1)
                    } else {
                        (scroll.offset.0, shown)
                    }
                }
                None => scroll.target.map_or(scroll.offset, |(_, to)| to),
            };
            let end = super::scroll_end_offset(n).unwrap_or((0.0, 0.0));
            let (along, length, now, most) = if scroll.horizontal {
                (at.x - page.x, viewport.width, offset.0, end.0)
            } else {
                (at.y - page.y, viewport.height, offset.1, end.1)
            };
            let step = edge_speed(along, length, AUTOSCROLL_INNER_ZONE).0;
            let to = (now + step).clamp(0.0, most.max(0.0));
            if step == 0.0 || (to - now).abs() < 0.5 {
                continue;
            }
            let (x, y) = if scroll.horizontal {
                (to, offset.1)
            } else {
                (offset.0, to)
            };
            return Some((
                id,
                Command::ScrollTo {
                    x: Points(x),
                    y: Points(y),
                    animated: false,
                },
            ));
        }
        None
    }

    /// Number of ancestors of `key` along its `parent` chain (0 at a root).
    fn tree_depth(&self, key: Key) -> u32 {
        let mut depth = 0;
        let mut k = self.nodes[key as usize].parent;
        while k != NO_KEY {
            depth += 1;
            k = self.nodes[k as usize].parent;
        }
        depth
    }

    /// Sets or clears the `data-*` attribute `name` of view `key`.
    fn set_drag_flag(&mut self, key: Key, name: &'static str, on: bool) {
        let mut data = self.nodes[key as usize].rare().data.to_vec();
        match (data.binary_search(&name), on) {
            (Err(i), true) => data.insert(i, name),
            (Ok(i), false) => {
                data.remove(i);
            }
            _ => return,
        }
        self.set_projected_data(key, data.into_boxed_slice());
    }

    /// `data`, the `data-*` attributes a component projects on view `key`,
    /// with those of the drag going on.
    pub(super) fn with_drag_flags(
        &self,
        key: Key,
        data: Box<[&'static str]>,
    ) -> Box<[&'static str]> {
        let Some(drag) = self.drag.active.as_deref() else {
            return data;
        };
        let id = self.nodes[key as usize].id;
        let flags = [
            (drag.source == id).then_some(DRAGGING),
            (drag.over.map(|(o, _)| o) == Some(id)).then_some(DRAG_OVER),
        ];
        if flags.iter().all(Option::is_none) {
            return data;
        }
        let mut data = data.into_vec();
        for name in flags.into_iter().flatten() {
            if let Err(i) = data.binary_search(&name) {
                data.insert(i, name);
            }
        }
        data.into_boxed_slice()
    }

    /// `dragValue` of view `key`.
    pub(super) fn set_drag_value(&mut self, key: Key, value: Option<DragValue>) {
        let node = &mut self.nodes[key as usize];
        let id = node.id;
        let was = node.drag_source;
        node.drag_source = value.is_some();
        match value {
            Some(value) => {
                self.drag.sources.insert(id, value);
            }
            None => {
                self.drag.sources.remove(&id);
                if self.drag.pending.as_ref().is_some_and(|p| p.source == id) {
                    self.drag.pending = None;
                }
                if self.drag.active.as_ref().is_some_and(|d| d.source == id) {
                    self.end_drag();
                }
            }
        }
        // It listens to touches while it is a source.
        if was != self.nodes[key as usize].drag_source {
            self.mark(key, super::dirty::EVENTS);
        }
    }

    /// `canDrop` of view `id`.
    pub(super) fn set_can_drop(&mut self, id: NodeId, can_drop: Option<CanDrop>) {
        match can_drop {
            Some(c) => self.drag.can_drop.insert(id, c),
            None => self.drag.can_drop.remove(&id),
        };
    }

    /// View `id` started or stopped listening to `onDrop`.
    pub(super) fn drop_listened(&mut self, id: NodeId, listens: bool) {
        if listens {
            self.drag.targets.insert(id);
        } else {
            self.drag.targets.remove(&id);
            if let Some(drag) = self.drag.active.as_mut() {
                drag.answers.remove(&id);
            }
        }
        if self.drag.active.is_some() {
            self.resolve_drag();
        }
    }

    /// View `id` is released: it is no source or destination any more, and
    /// the drag of it ends.
    pub(super) fn drag_released(&mut self, id: NodeId) {
        if let Some(made) = self.drag.previews.remove(&id) {
            self.release_drag_preview(made);
        }
        self.drag.sources.remove(&id);
        self.drag.can_drop.remove(&id);
        let target = self.drag.targets.remove(&id);
        if self.drag.pending.as_ref().is_some_and(|p| p.source == id) {
            self.drag.pending = None;
        }
        let Some(drag) = self.drag.active.as_mut() else {
            return;
        };
        if drag.source == id {
            self.end_drag();
        } else if target {
            drag.answers.remove(&id);
            if drag.over.is_some_and(|(o, _)| o == id) {
                drag.over = None;
            }
        }
    }

    /// `dragPreview` of view `key`: an overlay the core makes inside it,
    /// holding the element JS made, hidden until it is dragged.
    pub(super) fn set_drag_preview(&mut self, key: Key, content: Option<NodeId>) {
        let id = self.nodes[key as usize].id;
        let made = self.drag.previews.get(&id).copied();
        match (content, made) {
            (None, None) => {}
            (None, Some(made)) => {
                self.drag.previews.remove(&id);
                self.release_drag_preview(made);
            }
            (Some(content), Some(made)) if made.content == content => {}
            (Some(content), made) => {
                let overlay = match made {
                    Some(made) => {
                        self.detach_drag_preview(made.content);
                        made.overlay
                    }
                    None => match self.make_drag_preview(id) {
                        Some(overlay) => overlay,
                        None => return,
                    },
                };
                if let Err(e) = self.insert(overlay, content, None) {
                    log::error!(target: "js", "a drag preview's element is not shown: {e:?}");
                    self.drag.previews.remove(&id);
                    let _ = self.release(overlay);
                    return;
                }
                self.drag
                    .previews
                    .insert(id, MadePreview { overlay, content });
            }
        }
    }

    /// A drag preview overlay inside view `id` (as Rust's `drag_preview`
    /// makes one).
    fn make_drag_preview(&mut self, id: NodeId) -> Option<NodeId> {
        let overlay = self.components.alloc();
        let mut ops = vec![
            Op::Create {
                id: overlay,
                tag: Tag::Overlay,
            },
            Op::SetProp {
                id: overlay,
                prop: Prop::PointerEvents(PointerEvents::None),
            },
        ];
        ops.extend(
            [
                OverlayProp::DragPreview(true),
                OverlayProp::Placement(Placement::Bottom),
                OverlayProp::Align(Align::Start),
                OverlayProp::Offset(Points::ZERO),
                OverlayProp::Margin(Points::ZERO),
            ]
            .map(|prop| Op::SetProp {
                id: overlay,
                prop: Prop::Overlay(prop),
            }),
        );
        for op in ops {
            if let Err(e) = self.apply_op(op) {
                log::error!(target: "js", "a drag preview is not made: {e:?}");
                return None;
            }
        }
        if let Err(e) = self.insert(id, overlay, None) {
            log::error!(target: "js", "a drag preview is not made: {e:?}");
            let _ = self.release(overlay);
            return None;
        }
        Some(overlay)
    }

    /// The element shown as a drag preview leaves it (it stays JS's).
    fn detach_drag_preview(&mut self, content: NodeId) {
        if let Ok(k) = self.key(content)
            && self.nodes[k as usize].parent != NO_KEY
        {
            self.detach(k);
        }
    }

    fn release_drag_preview(&mut self, made: MadePreview) {
        self.detach_drag_preview(made.content);
        let _ = self.release(made.overlay);
    }

    /// Whether source `id`'s drag preview is shown.
    #[cfg(test)]
    pub(super) fn drag_preview_shown(&self, id: NodeId) -> bool {
        self.drag_preview_of(id)
            .is_some_and(|k| self.overlay(k).is_some_and(|s| s.host.is_some()))
    }

    /// The overlay holding source `id`'s drag preview.
    fn drag_preview_of(&self, id: NodeId) -> Option<Key> {
        match self.drag.previews.get(&id) {
            Some(made) => self.key(made.overlay).ok(),
            None => self.key(id).ok().and_then(|key| {
                self.nodes[key as usize]
                    .children
                    .iter()
                    .copied()
                    .find(|&c| {
                        self.nodes[c as usize].is_overlay()
                            && self.overlay(c).is_some_and(|s| s.drag_preview)
                    })
            }),
        }
    }

    /// Shows source `id`'s drag preview with its top left corner at `at`,
    /// or hides it (`None`).
    fn show_drag_preview(&mut self, id: NodeId, at: Option<Point<Points>>) {
        let overlay = self.drag_preview_of(id);
        let Some(overlay) = overlay else {
            return;
        };
        self.set_drag_preview_shown(overlay, at.is_some());
        if let Some(at) = at {
            self.set_overlay_config(overlay, |c| c.anchor = OverlayAnchor::Point(at));
        }
    }
}
