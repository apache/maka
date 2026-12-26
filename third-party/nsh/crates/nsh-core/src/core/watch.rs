//! The views' watches of scroll views they did not make (`element::watch`):
//! their targets resolved and changes delivered, once per commit round; and
//! their watches of the order of elements, put in tree order in the round
//! they were invalidated in, or in which a node moved inside the subtree
//! their elements share; and their watches of where elements are,
//! measured at the end of every round.

use std::{cell::Cell, rc::Rc};

use rustc_hash::FxHashSet;

use super::{Core, Key, NO_KEY};
use crate::{
    Measurement, NodeId, TextEngine,
    element::{
        ElementRef, ScrollEvent, caught, untracked,
        watch::{FocusHandler, MeasureHandler, Order, OrderElements, OrderHandler, ScrollHandler},
    },
    geometry::{Points, Size},
};

/// An order watch due to be looked at, taken out of the executor's list so
/// its elements and handler run with no borrow held.
struct Due {
    elements: OrderElements,
    handler: OrderHandler,
    away: Rc<Cell<bool>>,
    placement: bool,
    container: Rc<Cell<Option<NodeId>>>,
}

/// A watch as one round sees it, taken out of the executor's list so its
/// target and handler run with no borrow held.
struct Seen {
    id: u32,
    target: Rc<dyn Fn() -> Option<NodeId>>,
    handler: ScrollHandler,
    last: Option<ScrollEvent>,
}

/// A focus watch as one round sees it, taken out of the executor's list.
struct SeenFocus {
    id: u32,
    target: Rc<dyn Fn() -> Option<NodeId>>,
    handler: FocusHandler,
    last: Option<bool>,
}

/// What a watch watches, resolved whenever the core looks.
type WatchTarget = Rc<dyn Fn() -> Option<NodeId>>;

/// A measure watch as one round sees it, taken out of the executor's list.
pub(super) struct SeenMeasure {
    id: u32,
    target: WatchTarget,
    handler: MeasureHandler,
    last: Option<(Measurement, Size<Points>)>,
}

impl<M: TextEngine> Core<M> {
    /// Resolves the watches' targets and runs those whose target moved, was
    /// laid out again or was found; whether a handler ran (another round
    /// sends what it changed).
    pub(super) fn sync_watches(&mut self) -> bool {
        let ordered = self.sync_orders();
        let focused = self.sync_focus_watches();
        let measured = self.sync_measure_watches();
        let directed = self.sync_direction_watches();
        self.sync_scroll_watches() || ordered || focused || measured || directed
    }

    /// A changed signal requests another commit round, which applies the
    /// dependent component bindings before this mount batch is sent.
    fn sync_direction_watches(&mut self) -> bool {
        let mut watches = self.components.executor.watches.borrow_mut();
        if !std::mem::take(&mut watches.directions_dirty) || watches.directions.is_empty() {
            return false;
        }
        let _entered = self.components.runtime.enter();
        let updates: Vec<_> = watches
            .directions
            .iter()
            .filter_map(|watch| {
                let rtl = watch
                    .target
                    .node()
                    .and_then(|id| self.key(id).ok())
                    .map(|key| self.nodes[key as usize].rtl);
                let before = untracked(|| watch.rtl.try_get())?;
                (before != rtl).then_some((watch.rtl, rtl))
            })
            .collect();
        drop(watches);
        let changed = !updates.is_empty();
        for (signal, rtl) in updates {
            signal.try_set(rtl);
        }
        changed
    }

    /// Measures the measure watches' elements and tells the handlers of
    /// those found or moved since they last looked; whether one ran.
    fn sync_measure_watches(&mut self) -> bool {
        self.measure_ran.clear();
        if self
            .components
            .executor
            .watches
            .borrow()
            .measures
            .is_empty()
        {
            return false;
        }
        let watches = self.components.executor.watches.clone();
        // The buffer of the last round, emptied: no allocation per round.
        let mut seen = std::mem::take(&mut self.measure_seen);
        seen.extend(watches.borrow().measures.iter().map(|w| SeenMeasure {
            id: w.id,
            target: w.target.clone(),
            handler: w.handler.clone(),
            last: w.last,
        }));
        let _entered = self.components.runtime.enter();
        let mut ran = false;
        for w in seen.drain(..) {
            // Removed by an earlier handler of this round (its owner went):
            // it hears nothing more, and its target, which may read what
            // went with that owner, is not asked.
            if !watches.borrow().measures.iter().any(|k| k.id == w.id) {
                continue;
            }
            let now = untracked(|| (w.target)()).and_then(|id| self.measure_in_root(id));
            if now == w.last {
                continue;
            }
            if let Some(kept) = watches
                .borrow_mut()
                .measures
                .iter_mut()
                .find(|k| k.id == w.id)
            {
                kept.last = now;
            }
            // Gone or not laid out: nothing to place, and the next element
            // found is heard.
            let Some((measurement, root)) = now else {
                continue;
            };
            if let Err(message) = caught(|| (w.handler)(&measurement, root)) {
                log::error!(target: "js", "a measure watch failed: {message}");
            }
            self.apply_actions();
            self.measure_ran.push(w.id);
            match self.measure_runs.iter_mut().find(|(id, _)| *id == w.id) {
                Some((_, runs)) => *runs += 1,
                None => self.measure_runs.push((w.id, 1)),
            }
            ran = true;
        }
        self.measure_seen = seen;
        ran
    }

    /// The rounds of a commit stopped while measure watches still ran:
    /// those that ran in the last round and in an earlier one of the
    /// commit (each placing moved what it measures again) take the current
    /// layout as what they last saw, without hearing it, so a later commit
    /// does not run the rounds again unless something else moves them. A
    /// watch that ran for the first time in the last round heard a move
    /// that something else made, and keeps it to hear in the next commit.
    pub(super) fn settle_measure_watches(&mut self) {
        let restless = |id: u32| {
            self.measure_ran.contains(&id)
                && self
                    .measure_runs
                    .iter()
                    .any(|&(of, runs)| of == id && runs > 1)
        };
        if !self.measure_ran.iter().any(|&id| restless(id)) {
            return;
        }
        let watches = self.components.executor.watches.clone();
        let targets: Vec<(u32, WatchTarget)> = watches
            .borrow()
            .measures
            .iter()
            .filter(|w| restless(w.id))
            .map(|w| (w.id, w.target.clone()))
            .collect();
        self.measure_ran.clear();
        let _entered = self.components.runtime.enter();
        for (id, target) in targets {
            let now = untracked(|| target()).and_then(|node| self.measure_in_root(node));
            if let Some(kept) = watches
                .borrow_mut()
                .measures
                .iter_mut()
                .find(|k| k.id == id)
            {
                kept.last = now;
            }
        }
        log::warn!(
            "views placed by where they are kept moving for {} rounds of a commit",
            super::MAX_VIRTUAL_ROUNDS
        );
    }

    /// Tells the focus watches whose element the focus came into or left
    /// since they last looked; whether a handler ran. Nothing to do unless
    /// the focus moved or a watch has not found its element yet.
    fn sync_focus_watches(&mut self) -> bool {
        let watches = self.components.executor.watches.clone();
        let moved = std::mem::take(&mut self.focus_within_changed);
        if watches.borrow().focus.is_empty() || !moved && !watches.borrow().focus_unresolved() {
            return false;
        }
        let seen: Vec<SeenFocus> = watches
            .borrow()
            .focus
            .iter()
            .filter(|w| moved || w.last.is_none())
            .map(|w| SeenFocus {
                id: w.id,
                target: w.target.clone(),
                handler: w.handler.clone(),
                last: w.last,
            })
            .collect();
        let _entered = self.components.runtime.enter();
        let mut ran = false;
        let leaving = seen.iter().filter(|watch| watch.last == Some(true));
        let entering = seen.iter().filter(|watch| watch.last != Some(true));
        for w in leaving.chain(entering) {
            // An element gone from the tree (removed, or the ref on none)
            // holds no focus: one gone with the focus inside is left, and
            // the ref's next element starts from outside, so the focus
            // coming into it is heard. One never found stays unfound.
            let now = match untracked(|| (w.target)()) {
                Some(node) => self.has_focus_within(node),
                None if w.last.is_some() => false,
                None => continue,
            };
            if let Some(kept) = watches.borrow_mut().focus.iter_mut().find(|k| k.id == w.id) {
                kept.last = Some(now);
            }
            // Found for the first time: what holds is where it starts, not
            // a move (a watch made while the focus is inside hears it
            // leave, not come).
            if w.last.is_none_or(|last| last == now) {
                continue;
            }
            if let Err(message) = caught(|| (w.handler)(now)) {
                log::error!(target: "js", "a focus watch failed: {message}");
            }
            self.apply_actions();
            ran = true;
        }
        ran
    }

    /// Notes that a node moved from parent `from` to parent `to`, for the
    /// order watches to look at at the end of the round.
    pub(super) fn note_move(&mut self, from: Key, to: Key) {
        let moved = &mut self.components.moved;
        for key in [from, to] {
            let id = self.nodes[key as usize].id;
            // A keyed reorder moves its rows within one parent: noted once.
            if moved.last() != Some(&id) {
                moved.push(id);
            }
        }
    }

    /// Notes that node `key` leaves its parent, for the order watches that
    /// follow their elements out of the tree.
    pub(super) fn note_departure(&mut self, key: Key) {
        let parent = self.nodes[key as usize].parent;
        if parent != NO_KEY && self.components.executor.watches.borrow().placements > 0 {
            self.note_relinked(parent);
        }
    }

    /// Notes that a node of no parent came into `parent`: what an order
    /// watch knows to be out of the tree may be back.
    pub(super) fn note_arrival(&mut self, parent: Key) {
        if self.components.executor.watches.borrow().away {
            self.note_relinked(parent);
        }
    }

    fn note_relinked(&mut self, parent: Key) {
        let id = self.nodes[parent as usize].id;
        let relinked = &mut self.components.relinked;
        if relinked.last() != Some(&id) {
            relinked.push(id);
        }
    }

    /// Puts the elements of the order watches invalidated since in tree
    /// order and tells their handlers; whether one ran.
    fn sync_orders(&mut self) -> bool {
        let watches = self.components.executor.watches.clone();
        if !self.components.moved.is_empty() {
            let mut moved = std::mem::take(&mut self.components.moved);
            if !watches.borrow().orders.is_empty() {
                self.dirty_moved_orders(&watches.borrow().orders, &moved);
            }
            // The buffer is kept for the next round's moves.
            moved.clear();
            self.components.moved = moved;
        }
        if !self.components.relinked.is_empty() {
            let mut relinked = std::mem::take(&mut self.components.relinked);
            self.dirty_relinked_orders(&watches.borrow().orders, &relinked);
            relinked.clear();
            self.components.relinked = relinked;
        }
        if !watches.borrow().orders_dirty() {
            return false;
        }
        let due: Vec<Due> = watches
            .borrow()
            .orders
            .iter()
            .filter(|o| o.dirty.replace(false))
            .map(|o| Due {
                elements: o.elements.clone(),
                handler: o.handler.clone(),
                container: o.container.clone(),
                away: o.away.clone(),
                placement: o.placement,
            })
            .collect();
        let _entered = self.components.runtime.enter();
        let mut ran = false;
        for Due {
            elements,
            handler,
            container,
            away,
            placement,
        } in due
        {
            let nodes: Vec<Option<NodeId>> = untracked(|| (elements)())
                .iter()
                .map(ElementRef::node)
                .collect();
            let paths: Vec<Option<Vec<u32>>> = nodes
                .iter()
                .map(|node| node.and_then(|id| self.tree_path(id)))
                .collect();
            let out: Vec<bool> = nodes
                .iter()
                .zip(&paths)
                .map(|(node, path)| node.is_some() && path.is_none())
                .collect();
            // One away may come back anywhere, beside a lone element left too.
            let followed_away = placement && out.contains(&true);
            away.set(followed_away);
            container.set(if followed_away {
                None
            } else {
                self.common_ancestor(&paths)
            });
            let mut order: Vec<usize> = (0..nodes.len()).collect();
            // Stable: what is not in the tree keeps its place among itself.
            order.sort_by(|&a, &b| match (&paths[a], &paths[b]) {
                (Some(path), Some(other)) => path.cmp(other),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            });
            match caught(|| handler(&order, &out)) {
                Ok(false) => continue,
                Ok(true) => {}
                Err(message) => {
                    log::error!(target: "js", "an order watch failed: {message}");
                }
            }
            self.apply_actions();
            ran = true;
        }
        let mut watches = watches.borrow_mut();
        watches.away = watches.orders.iter().any(|o| o.away.get());
        ran
    }

    /// Marks the order watches a move may have reordered: those whose
    /// elements' common ancestor is one of the parents nodes moved out of
    /// or into, or an ancestor of one. The order of nodes changes only
    /// among the children of a parent a node moved in or out of, so
    /// elements below none of those parents keep theirs.
    fn dirty_moved_orders(&self, orders: &[Order], moved: &[NodeId]) {
        // A parent gone since (released in the same round) leaves its
        // ancestors unknown: every watch looks again.
        let all = moved.iter().any(|&id| self.key(id).is_err());
        self.dirty_orders_above(orders.iter(), moved, all);
    }

    /// [`Self::dirty_moved_orders`] for the watches that follow their
    /// elements' placement, of the parents nodes left or came to. One
    /// released since is skipped: as it went, the parent it left was noted.
    /// Elements that leave with what holds them all (a page with its groups,
    /// a group's only element) are not noticed.
    fn dirty_relinked_orders(&self, orders: &[Order], relinked: &[NodeId]) {
        self.dirty_orders_above(orders.iter().filter(|o| o.placement), relinked, false);
    }

    /// Marks those of `orders` whose container is one of `parents` or above
    /// one, or all of them.
    fn dirty_orders_above<'a>(
        &self,
        orders: impl Iterator<Item = &'a Order>,
        parents: &[NodeId],
        all: bool,
    ) {
        let mut above: FxHashSet<Key> = FxHashSet::default();
        for &id in parents {
            let Ok(mut key) = self.key(id) else {
                continue;
            };
            // What is in the set already has its ancestors in it too.
            while key != NO_KEY && above.insert(key) {
                key = self.nodes[key as usize].parent;
            }
        }
        for order in orders {
            if order.dirty.get() {
                continue;
            }
            let reached = all
                || order
                    .container
                    .get()
                    .and_then(|id| self.key(id).ok())
                    .is_none_or(|key| above.contains(&key));
            if reached {
                order.dirty.set(true);
            }
        }
    }

    /// The node the paths ([`Self::tree_path`]) of elements in the tree all
    /// go through last: their nearest common ancestor (an element itself,
    /// when it is the only one); `None` when none is in the tree.
    fn common_ancestor(&self, paths: &[Option<Vec<u32>>]) -> Option<NodeId> {
        let mut present = paths.iter().flatten();
        let first = present.next()?;
        let shared = present.fold(first.len(), |len, path| {
            first[..len]
                .iter()
                .zip(path)
                .take_while(|(a, b)| a == b)
                .count()
        });
        let mut key = self.root;
        for &at in &first[..shared] {
            key = *self.nodes[key as usize].children.get(at as usize)?;
        }
        Some(self.nodes[key as usize].id)
    }

    /// The indices of node `id` and its ancestors among their parents'
    /// children, from the root's down: what orders nodes as the tree does.
    /// `None` when it is not in the root's tree.
    fn tree_path(&self, id: NodeId) -> Option<Vec<u32>> {
        let mut key: Key = self.key(id).ok()?;
        let mut path = Vec::new();
        while key != self.root {
            let parent = self.nodes[key as usize].parent;
            if parent == NO_KEY {
                return None;
            }
            let at = self.nodes[parent as usize]
                .children
                .iter()
                .position(|&c| c == key)?;
            path.push(at as u32);
            key = parent;
        }
        path.reverse();
        Some(path)
    }

    /// Resolves the scroll watches' targets and runs those whose target
    /// moved, was laid out again or was found; whether a handler ran.
    fn sync_scroll_watches(&mut self) -> bool {
        let watches = self.components.executor.watches.clone();
        let seen: Vec<Seen> = watches
            .borrow()
            .list
            .iter()
            .map(|w| Seen {
                id: w.id,
                target: w.target.clone(),
                handler: w.handler.clone(),
                last: w.last,
            })
            .collect();
        if seen.is_empty() {
            return self.sync_watched_inputs(Vec::new());
        }
        let _entered = self.components.runtime.enter();
        let mut ran = false;
        let mut inputs = Vec::new();
        for w in seen {
            let node = untracked(|| (w.target)()).unwrap_or(0);
            if self.is_multiline_input(node) {
                inputs.push(node);
            }
            let now = self.scroll_report(node);
            if now == w.last {
                continue;
            }
            Self::note_watch(&watches, w.id, now);
            if let Some(event) = now {
                if let Err(message) = caught(|| (w.handler)(&event)) {
                    log::error!(target: "js", "a scroll watch failed: {message}");
                }
                self.apply_actions();
                ran = true;
            }
        }
        self.sync_watched_inputs(inputs) || ran
    }

    /// Whether `id` is a multiline input.
    fn is_multiline_input(&self, id: NodeId) -> bool {
        self.key(id)
            .ok()
            .and_then(|key| self.nodes[key as usize].input.as_ref())
            .is_some_and(|input| input.config.multiline)
    }

    /// The multiline inputs scroll watches follow now are `inputs`: their
    /// platforms report how far their text scrolls, as for a built-in bar
    /// (`InputConfig::report_scroll`), and those no watch follows any more
    /// stop. Nothing is reported for an input nothing follows, so its
    /// scrolling costs no report. Whether a config changed (another round
    /// sends it).
    pub(super) fn sync_watched_inputs(&mut self, mut inputs: Vec<NodeId>) -> bool {
        inputs.sort_unstable();
        inputs.dedup();
        if inputs == self.watched_inputs {
            return false;
        }
        let before = std::mem::replace(&mut self.watched_inputs, inputs);
        let mut changed = false;
        let (gone, came) = (
            before
                .iter()
                .filter(|id| self.watched_inputs.binary_search(id).is_err()),
            self.watched_inputs
                .iter()
                .filter(|id| before.binary_search(id).is_err()),
        );
        let flips: Vec<(NodeId, bool)> = gone
            .map(|&id| (id, false))
            .chain(came.map(|&id| (id, true)))
            .collect();
        for (id, watched) in flips {
            let Ok(key) = self.key(id) else { continue };
            let Some(input) = self.nodes[key as usize].input.as_mut() else {
                continue;
            };
            input.watched = watched;
            if !watched && input.bar.is_none() {
                // What it last reported goes stale once it reports nothing.
                input.scroll = None;
            }
            self.mark(key, super::dirty::INPUT);
            changed = true;
        }
        changed
    }

    /// Records what watch `id` reported, if it is still there.
    fn note_watch(
        watches: &std::cell::RefCell<crate::element::watch::Watches>,
        id: u32,
        last: Option<ScrollEvent>,
    ) {
        if let Some(w) = watches.borrow_mut().list.iter_mut().find(|w| w.id == id) {
            w.last = last;
        }
    }

    /// What `on_scroll` would report of scroll view (or list) `id` now, or
    /// of a multiline input whose platform reports its scrolling; none for
    /// a node that is not one, or not made yet.
    pub(super) fn scroll_report(&self, id: NodeId) -> Option<ScrollEvent> {
        let node = &self.nodes[self.key(id).ok()? as usize];
        if !node.created {
            return None;
        }
        if let Some(input) = node.input.as_ref() {
            let s = input.scroll?;
            return Some(ScrollEvent {
                offset: s.offset,
                delta: crate::geometry::Point::default(),
                content_size: s.content,
                size: s.viewport,
                zoom_scale: 1.0,
            });
        }
        let scroll = node.scroll.as_ref()?;
        let frame = node.frame.size;
        let content = scroll.content.unwrap_or(frame);
        let (x, y) = scroll.offset;
        Some(ScrollEvent {
            offset: crate::geometry::point(crate::geometry::px(x), crate::geometry::px(y)),
            delta: crate::geometry::Point::default(),
            content_size: content * scroll.zoom,
            size: frame,
            zoom_scale: scroll.zoom,
        })
    }
}
