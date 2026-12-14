//! Shared elements (`sharedElement`, `View::shared_element`): a view that
//! leaves and a view that comes in the same commit carrying the same key
//! are one element moving. The new view starts at the frame the old one
//! showed at and moves to its own with its `sharedTransition` (a layout
//! animation of its frame alone, `layout_scope.rs`'s), natively, as
//! Compose's `sharedElement` and Framer Motion's `layoutId` do.
//!
//! The pair is found in the commit: the old view's frame is taken as it is
//! released (in the window, through the scroll views and list cells around
//! it, `follow.rs`'s walk), the new one's after this commit's layout. No
//! lookahead and no snapshot: both ends are live views the core laid out.
//! A source that does not show (a spare list cell, a view never laid out)
//! pairs with nothing, and the new view appears as it would without a key.
//! With reduced motion the new view is placed at once.
//!
//! A view keyed with `sharedBounds` (`View::shared_bounds`) is a container
//! whose content differs at its two ends (a card opening as its detail):
//! its bounds move the same way, and the content crossfades: the new view
//! fades in from the old one's corners to its own while the old one fades
//! out (a layout animation's delete phase) moving onto the new bounds, as
//! Compose's `sharedBounds` does. The old one is drawn from the first frame
//! where it showed, above the views around it, also when it leaves with a
//! view it was in: the nearest view it was in that stays holds it, and
//! its deletion waits until the move settles.
//!
//! While it moves, the view draws above the views around it: it and each
//! view it is in that its move goes out of go on top of their siblings (as
//! a `zIndex` above every other one would put them, through the same
//! native restacking on each platform), and go back to their places when
//! the move has settled. A view holding the whole move stays in its place,
//! so views moving within it (tiles shifting in a row) never put it back
//! over a view another move goes into. Views that clip it (a scroll view it is in, a
//! parent with `overflow: hidden`) still do.
//!
//! Nothing runs while no view carries a key: the keys are kept beside the
//! nodes, removing a view looks at them only while there is one (or a
//! move still lifts views), and the commit returns at once on empty lists.

use std::sync::Arc;

use rustc_hash::FxHashMap;

use super::{Core, Key, NO_KEY};
use crate::{
    LayoutAnimation, LayoutCurve, LayoutProperty, LayoutTransition, MountItem, NodeId, Transition,
    TransitionProps,
    element::task::{Action, Task, act_after},
    geometry::{Bounds, Point, Points, point, px, size},
    style::ViewStyle,
    text::TextEngine,
};

/// The `zIndex` a moving shared element and the views it is in take: above
/// any an app gives, below the built-in scroll bars (`stack_rank`).
const LIFTED: i32 = i32::MAX - 1;

/// What a view that is a shared element holds.
#[derive(Debug, Default)]
pub(super) struct Shared {
    /// Its key; `None` while only its transition is set.
    key: Option<Arc<str>>,
    /// How it moves from where its pair showed; `None`: the default.
    transition: Option<LayoutTransition>,
    /// Keyed with `sharedBounds`: its content crossfades with its pair's.
    bounds: bool,
}

/// A keyed view taken out in this commit.
#[derive(Debug)]
struct Leaving {
    name: Arc<str>,
    /// Where it showed in the window.
    frame: Bounds<Points>,
    /// The views it was in (key and id), its parent first: for
    /// `sharedBounds`, the first still in the window after the commit
    /// holds it while it fades.
    ancestors: Vec<(Key, NodeId)>,
    id: NodeId,
    /// It and the views in it: their deletion waits for its fade.
    subtree: Vec<NodeId>,
    /// The view taken out with it in it (itself, or a view it was in).
    taken: NodeId,
    /// Its style as mounted (corners for `sharedBounds`).
    style: Box<ViewStyle>,
    /// The layout root it was in ([`Core::shared_root`]).
    root: NodeId,
    /// It leaves with a hero page being popped: the shared element of its
    /// key on the page below, which it goes back into.
    reverse: Option<NodeId>,
}

/// A shared element's move when it has no `sharedTransition`.
pub(crate) const DEFAULT_SHARED_TRANSITION: LayoutTransition =
    LayoutTransition::new(crate::LayoutCurve::EaseInEaseOut, 300.0);

/// The shared elements, kept beside the nodes (few views carry one).
#[derive(Debug, Default)]
pub(super) struct SharedElements {
    /// The views that carry a key or a transition.
    pub(super) views: FxHashMap<Key, Shared>,
    /// Keyed views taken out in this commit, with where they showed.
    leaving: Vec<Leaving>,
    /// Views keyed in this commit (made with a key, or given one).
    entering: Vec<(Key, NodeId)>,
    /// The views lifted above their siblings while a shared element moves:
    /// their own `zIndex` and how many moves lift them. By node id, which
    /// is never given to another node: a lifted view can be released
    /// before the moves lifting it settle (the row a large view opened in
    /// goes with it when it closes), and its slab key freed or reused
    /// meanwhile.
    pub(super) lifted: FxHashMap<NodeId, (i32, u32)>,
    /// The moves running, by the moving view: the views each lifts, and
    /// the timer that sets them back when it settles.
    moving: FxHashMap<NodeId, Move>,
    /// The pages and dialogs with an `ios={{ zoomTransition }}` key.
    pub(super) zooming: Vec<Key>,
    /// Of those, the ones whose source may have changed in this commit.
    pub(super) zoom_changed: Vec<Key>,
    /// The pages with `animation="shared"` (hero pages): their shared
    /// elements are heroes.
    pub(super) heroes: Vec<Key>,
    /// The pages inserted in this commit: only a page pushed in it grows
    /// its heroes out of the page below, not one already on top whose hero
    /// view comes later (an image shown once it loads).
    pub(super) pushed: Vec<Key>,
}

/// A shared element moving: what it lifts until its timer fires.
#[derive(Debug)]
struct Move {
    lifts: Vec<NodeId>,
    /// The released views of its `sharedBounds` pair, fading out: deleted
    /// when it settles.
    fading: Vec<NodeId>,
    _settled: Task<()>,
}

/// How a parent's children project into the window: their own scroll
/// offset and zoom first (when it scrolls), then the zoom of every scroll
/// view strictly above it. The parent frame's window origin is the
/// translation of that projection; ancestor offsets and origins cancel in
/// its inverse.
#[derive(Clone, Copy)]
struct ParentTransform {
    origin: Point<Points>,
    outer_zoom: f32,
    scroll_offset: (f32, f32),
    zoom: f32,
}

impl<M: TextEngine> Core<M> {
    /// The view `key` is the shared element `shared` (its bounds alone,
    /// its content crossfading, when `bounds`), or none.
    pub(super) fn set_shared_element(&mut self, key: Key, shared: Option<Arc<str>>, bounds: bool) {
        let Some(shared) = shared else {
            if let Some(s) = self.shared.views.get_mut(&key)
                && s.bounds == bounds
            {
                let old = s.key.take();
                if let Some(old) = old
                    && !self.shared.zooming.is_empty()
                {
                    self.zoom_sources_changed(&old);
                }
                let Some(s) = self.shared.views.get_mut(&key) else {
                    return;
                };
                s.bounds = false;
                if s.transition.is_none() {
                    self.shared.views.remove(&key);
                }
            }
            return;
        };
        let s = self.shared.views.entry(key).or_default();
        s.bounds = bounds;
        if s.key.as_ref() != Some(&shared) {
            let old = s.key.replace(shared.clone());
            let id = self.nodes[key as usize].id;
            self.shared.entering.push((key, id));
            if !self.shared.zooming.is_empty() {
                if let Some(old) = old {
                    self.zoom_sources_changed(&old);
                }
                self.zoom_sources_changed(&shared);
            }
        }
    }

    /// How the shared element `key` moves from its pair's frame.
    pub(super) fn set_shared_transition(&mut self, key: Key, transition: Option<LayoutTransition>) {
        match transition {
            Some(t) => self.shared.views.entry(key).or_default().transition = Some(t),
            None => {
                if let Some(s) = self.shared.views.get_mut(&key) {
                    s.transition = None;
                    if s.key.is_none() {
                        self.shared.views.remove(&key);
                    }
                }
            }
        }
    }

    /// View `key` is taken out of its parent: where the shared elements
    /// in its subtree show is noted for views coming with their keys in
    /// this commit.
    pub(super) fn shared_leaving(&mut self, key: Key) {
        let taken = self.nodes[key as usize].id;
        let mut pending = vec![key];
        while let Some(k) = pending.pop() {
            for &c in &self.nodes[k as usize].children {
                if self.nodes.get(c as usize).is_some_and(|n| n.parent == k) {
                    pending.push(c);
                }
            }
            let Some(name) = self.shared.views.get(&k).and_then(|s| s.key.clone()) else {
                continue;
            };
            if let Some(frame) = self.window_frame(k) {
                let id = self.nodes[k as usize].id;
                let mut ancestors = Vec::new();
                let mut a = self.nodes[k as usize].parent;
                while a != NO_KEY {
                    ancestors.push((a, self.nodes[a as usize].id));
                    a = self.nodes[a as usize].parent;
                }
                let mut subtree = Vec::new();
                let mut inside = vec![k];
                while let Some(v) = inside.pop() {
                    let node = &self.nodes[v as usize];
                    subtree.push(node.id);
                    inside.extend(
                        node.children
                            .iter()
                            .rev()
                            .filter(|&&c| self.own_child(v, c)),
                    );
                }
                let style = self.mounted_view_style(k);
                let reverse = if self.shared.heroes.is_empty() {
                    None
                } else {
                    self.hero_page(k, Some(key))
                        .and_then(|page| self.shared_source(&name, page))
                };
                let root = self.shared_root(k);
                self.shared.leaving.push(Leaving {
                    name,
                    frame,
                    ancestors,
                    id,
                    subtree,
                    taken,
                    style,
                    root,
                    reverse,
                });
            }
        }
    }

    /// View `key` is released: forgotten.
    pub(super) fn shared_released(&mut self, key: Key) {
        // A page released after the shared element it zoomed from (in the
        // same commit) has no options left to send: its key is freed.
        self.shared.zooming.retain(|&k| k != key);
        self.shared.zoom_changed.retain(|&k| k != key);
        self.shared.heroes.retain(|&k| k != key);
        if let Some(name) = self.shared.views.remove(&key).and_then(|s| s.key)
            && !self.shared.zooming.is_empty()
        {
            self.zoom_sources_changed(&name);
        }
        let id = self.nodes[key as usize].id;
        // Nothing to put back on it, and the moves still lifting it pass
        // over it when they settle.
        if !self.shared.lifted.is_empty() {
            self.shared.lifted.remove(&id);
        }
        // A move it was making ends with it: its timer goes with its node.
        if !self.shared.moving.is_empty() {
            self.settle_shared(id);
        }
    }

    /// Pairs the views keyed in this commit with those released, starting
    /// each at its pair's frame. After the commit's rounds, before scoped
    /// frames are split.
    pub(super) fn pair_shared_elements(&mut self) {
        // Hero pages pair across pages: a pushed one's hero with the
        // source still showing below it, a popped one's with the source it
        // goes back into.
        let pushed = std::mem::take(&mut self.shared.pushed);
        if !self.shared.heroes.is_empty() || self.shared.leaving.iter().any(|l| l.reverse.is_some())
        {
            self.pair_heroes(&pushed);
        }
        if self.shared.entering.is_empty() {
            self.shared.leaving.clear();
            return;
        }
        if self.shared.leaving.is_empty() {
            self.shared.entering.clear();
            return;
        }
        let entering = std::mem::take(&mut self.shared.entering);
        let mut leaving = std::mem::take(&mut self.shared.leaving);
        let reduce = self.class_env.reduce_motion;
        for (key, id) in entering {
            let Ok(k) = self.key(id) else { continue };
            if k != key {
                continue;
            }
            let Some(s) = self.shared.views.get(&key) else {
                continue;
            };
            let Some(name) = s.key.as_ref() else { continue };
            // Only within one layout root: a modal is placed by the
            // platform, so frames in two roots do not compare.
            let root = self.shared_root(key);
            let Some(at) = leaving
                .iter()
                .position(|l| &l.name == name && l.root == root)
            else {
                continue;
            };
            let transition = s.transition.unwrap_or(DEFAULT_SHARED_TRANSITION);
            let bounds = s.bounds;
            let old = leaving.swap_remove(at);
            let from = old.frame;
            if reduce {
                continue;
            }
            let node = &self.nodes[key as usize];
            let target = node.frame;
            if !node.created || !valid(&target) {
                continue;
            }
            let Some(transform) = self.parent_transform(node.parent) else {
                continue;
            };
            let start = window_to_parent(transform, from);
            if !finite(&start) || same_frame(&start, &target) {
                continue;
            }
            // Its frames in the batch give way to the move: it starts at
            // its pair's at once, then moves to its own, and the batch's
            // layout animation resumes after it.
            let before = self.current_layout_animation();
            self.mount
                .retain(|m| !matches!(m, MountItem::Frame { id: f, .. } if *f == id));
            self.mount.extend([
                MountItem::LayoutAnimation(LayoutAnimation::default()),
                MountItem::Frame { id, frame: start },
                MountItem::LayoutAnimation(LayoutAnimation {
                    update: Some(transition),
                    ..LayoutAnimation::default()
                }),
                MountItem::Frame { id, frame: target },
                MountItem::LayoutAnimation(before),
            ]);
            // The window area it crosses: from its pair's frame to its own
            // (through its parent's scroll offset and zoom).
            let to = self
                .window_frame_unclipped(key)
                .unwrap_or_else(|| parent_to_window(transform, target));
            // Its pair's old view moves onto its bounds while it fades.
            let fading = if bounds {
                self.crossfade(key, id, &old, to, transition)
            } else {
                Vec::new()
            };
            let path = union(&from, &to);
            self.lift_shared(key, id, path, &transition, fading);
        }
    }

    /// The hero pairs of this commit (`animation="shared"`), as
    /// same-commit pairs: a shared element coming in with a page pushed
    /// on top of its stack pairs with the view of its key
    /// showing on the page below, which stays where it is (it is noted as
    /// leaving without leaving: nothing of it moves, fades or goes); a
    /// popped page's hero pairs with that view again, which then comes
    /// back from the hero's frame to its own. Before the pairing of the
    /// commit's own views, which then moves them.
    fn pair_heroes(&mut self, pushed: &[Key]) {
        // Popped: the source comes back from where the hero showed.
        let mut sources = Vec::new();
        for l in &self.shared.leaving {
            let Some(source) = l.reverse else { continue };
            let Ok(k) = self.key(source) else { continue };
            if self.in_tree(k) && !self.shared.entering.iter().any(|&(_, id)| id == source) {
                sources.push((k, source));
            }
        }
        self.shared.entering.extend(sources);
        // Pushed: the hero starts where its source shows.
        let mut virtual_leaving = Vec::new();
        for &(key, id) in &self.shared.entering {
            if self.key(id) != Ok(key) {
                continue;
            }
            let Some(name) = self.shared.views.get(&key).and_then(|s| s.key.clone()) else {
                continue;
            };
            if self.shared.leaving.iter().any(|l| l.name == name) {
                continue;
            }
            let Some(page) = self
                .hero_page(key, None)
                .filter(|page| pushed.contains(page))
            else {
                continue;
            };
            // Only on top: a page below re-keying its view flies nothing.
            let stack = self.nodes[page as usize].parent;
            if stack == NO_KEY || self.nodes[stack as usize].children.last() != Some(&page) {
                continue;
            }
            let Some(source) = self.shared_source(&name, page) else {
                continue;
            };
            let Ok(sk) = self.key(source) else { continue };
            // Showing: one scrolled away pairs with nothing.
            let Some(frame) = self.window_frame(sk) else {
                continue;
            };
            virtual_leaving.push(Leaving {
                name,
                frame,
                ancestors: Vec::new(),
                id: source,
                subtree: Vec::new(),
                taken: source,
                style: self.mounted_view_style(sk),
                root: self.shared_root(sk),
                reverse: None,
            });
        }
        self.shared.leaving.extend(virtual_leaving);
    }

    /// The hero page `view` is on: the nearest page around it (itself
    /// included), when it is in [`SharedElements::heroes`]. With `within`,
    /// only a page at or inside it (the view taken out with it).
    fn hero_page(&self, view: Key, within: Option<Key>) -> Option<Key> {
        let mut page = view;
        while self.nodes[page as usize].kind != super::Kind::Screen {
            page = self.nodes[page as usize].parent;
            if page == NO_KEY {
                return None;
            }
        }
        if let Some(within) = within {
            let mut a = page;
            while a != within {
                a = self.nodes[a as usize].parent;
                if a == NO_KEY {
                    return None;
                }
            }
        }
        self.shared.heroes.contains(&page).then_some(page)
    }

    /// Shared element `key` (`id`) starts moving with `transition` across
    /// `path` (in the window): it and the views it is in that `path` goes
    /// out of go above their siblings until it settles. A view holding the
    /// whole path stays among its siblings, as the move covers none of
    /// them: when the large view opening out of a row of tiles moves while
    /// the tiles left in the row shift a little, the shifting tiles lift
    /// no more than themselves, and so never put the row back over the
    /// view the large one opens in (NSH #4247). `fading`: the released
    /// views of its `sharedBounds` pair, deleted when it settles.
    fn lift_shared(
        &mut self,
        key: Key,
        id: NodeId,
        path: Bounds<Points>,
        transition: &LayoutTransition,
        fading: Vec<NodeId>,
    ) {
        // A move it was still making gives way to this one.
        self.settle_shared(id);
        let mut lifts = Vec::new();
        let mut k = key;
        while k != NO_KEY && k != self.root {
            if k != key
                && self
                    .window_frame_unclipped(k)
                    .is_some_and(|f| contains(&f, &path))
            {
                break;
            }
            let node = &self.nodes[k as usize];
            let (node_id, parent) = (node.id, node.parent);
            let lifted = self
                .shared
                .lifted
                .entry(node_id)
                .or_insert((node.z_index, 0));
            lifted.1 += 1;
            lifts.push(node_id);
            if node.z_index != LIFTED {
                self.set_shared_z(k, LIFTED);
            }
            k = parent;
        }
        let delay = settle_duration(transition);
        let executor = self.components.executor.clone();
        let settled = act_after(&executor, id, delay, Action::SharedSettled(id));
        self.shared.moving.insert(
            id,
            Move {
                lifts,
                fading,
                _settled: settled,
            },
        );
    }

    /// Shared element `id` has settled (or moves again): the views it
    /// lifted go back among their siblings, and the old views that faded
    /// out over it are deleted.
    pub(super) fn settle_shared(&mut self, id: NodeId) {
        let Some(m) = self.shared.moving.remove(&id) else {
            return;
        };
        self.mount
            .extend(m.fading.into_iter().map(|id| MountItem::Delete { id }));
        for node_id in m.lifts {
            // Gone from the table once released.
            let Some(lifted) = self.shared.lifted.get_mut(&node_id) else {
                continue;
            };
            lifted.1 -= 1;
            if lifted.1 != 0 {
                continue;
            }
            let (z, _) = *lifted;
            self.shared.lifted.remove(&node_id);
            let Ok(k) = self.key(node_id) else { continue };
            // Given another `zIndex` meanwhile: not ours.
            if self.nodes[k as usize].z_index != LIFTED {
                continue;
            }
            self.set_shared_z(k, z);
        }
    }

    /// Gives `key` the `zIndex` `z` for a shared element's move, moving its
    /// native view only when that changes where it goes among its
    /// siblings: a view already on top (as most views a move lifts up to
    /// the window's root are) stays, as taking it out of its parent and
    /// putting it back costs the platform a pass over its whole subtree.
    fn set_shared_z(&mut self, key: Key, z: i32) {
        let parent = self.nodes[key as usize].parent;
        let was = (parent != NO_KEY).then(|| self.native_before(parent, key));
        self.nodes[key as usize].z_index = z;
        self.sync_rank(key, None);
        let now = (parent != NO_KEY).then(|| self.native_before(parent, key));
        if now != was {
            self.restack(key);
        }
    }

    /// `sharedBounds`: the new view `id` fades in from the old one's
    /// corners to its own while the old one fades out, its frame moving
    /// onto `bounds` (the new view's, in the window), both with
    /// `transition`. Returns the old views whose deletion waits for the
    /// fade.
    fn crossfade(
        &mut self,
        key: Key,
        id: NodeId,
        old: &Leaving,
        bounds: Bounds<Points>,
        transition: LayoutTransition,
    ) -> Vec<NodeId> {
        let to = self.mounted_view_style(key);
        let mut start = to.clone();
        start.opacity = 0.0;
        start.border_radius = old.style.border_radius;
        start.corner_radius = old.style.corner_radius;
        start.transition = None;
        let mut end = to;
        end.transition = Some(style_transition(&transition));
        self.mount
            .retain(|m| !matches!(m, MountItem::ViewStyle { id: v, .. } if *v == id));
        self.mount.extend([
            MountItem::ViewStyle { id, style: start },
            MountItem::ViewStyle { id, style: end },
        ]);
        self.fade_out(old, bounds, transition)
    }

    /// The old view of a `sharedBounds` pair shows where it showed, above
    /// the views around it, and fades out while its frame moves onto
    /// `bounds` (in the window; its content keeps its layout). The new
    /// view starts transparent, so until the old one is drawn nothing of
    /// the element would show: it is kept natively whether it was the view
    /// taken out or went with a view it was in. The nearest view it was in
    /// that stays in the window holds it, and the deletion of its views
    /// waits until the move settles, since a platform deleting a view ends
    /// its removal animation at once. Returns those views.
    fn fade_out(
        &mut self,
        old: &Leaving,
        bounds: Bounds<Points>,
        transition: LayoutTransition,
    ) -> Vec<NodeId> {
        let released = self
            .mount
            .iter()
            .any(|m| matches!(m, MountItem::Delete { id } if *id == old.id));
        if !released {
            // Kept by the app: it stays natively where the core has it,
            // and only goes on its own when it is the view taken out and
            // is out of the window (not moved elsewhere).
            let placed = self.key(old.id).is_ok_and(|k| self.in_tree(k));
            if old.taken != old.id || placed {
                return Vec::new();
            }
        }
        let Some(host) = old
            .ancestors
            .iter()
            .copied()
            .find(|&(k, a)| self.key(a).is_ok_and(|key| key == k) && self.in_tree(k))
        else {
            return Vec::new();
        };
        let Some(transform) = self.parent_transform(host.0) else {
            return Vec::new();
        };
        let start = window_to_parent(transform, old.frame);
        let end = window_to_parent(transform, bounds);
        if !finite(&start) || !finite(&end) {
            return Vec::new();
        }
        let mut inside = old.subtree.clone();
        inside.sort_unstable();
        let mut fading = Vec::new();
        self.mount.retain(|m| match *m {
            MountItem::Delete { id } if inside.binary_search(&id).is_ok() => {
                fading.push(id);
                false
            }
            MountItem::Remove { id } => id != old.id,
            _ => true,
        });
        // The layout animation the batch ends with goes on after it.
        let before = self.current_layout_animation();
        // It moves onto the new bounds (an update) as it fades (a delete).
        let fade = LayoutAnimation {
            update: Some(transition),
            delete: Some(LayoutTransition {
                property: LayoutProperty::Opacity,
                ..transition
            }),
            ..LayoutAnimation::default()
        };
        self.mount.extend([
            MountItem::LayoutAnimation(LayoutAnimation::default()),
            // Over what the batch put in its holder, at its own frame.
            MountItem::Insert {
                parent: host.1,
                child: old.id,
                before: None,
            },
            MountItem::Frame {
                id: old.id,
                frame: start,
            },
            MountItem::LayoutAnimation(fade),
            MountItem::Frame {
                id: old.id,
                frame: end,
            },
            MountItem::Remove { id: old.id },
            MountItem::LayoutAnimation(before),
        ]);
        fading
    }

    /// The layout animation currently active at the end of `self.mount`.
    fn current_layout_animation(&self) -> LayoutAnimation {
        self.mount
            .iter()
            .rev()
            .find_map(|m| match m {
                MountItem::LayoutAnimation(a) => Some(*a),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// The view a page or dialog zooms from (`ios={{ zoomTransition }}`):
    /// the shared element `name` laid out outside `screen`, on the page
    /// nearest below it when several carry the key, or none.
    pub(super) fn shared_source(&self, name: &str, screen: Key) -> Option<NodeId> {
        let stack = self.nodes[screen as usize].parent;
        let below = |k: Key| -> Option<Option<usize>> {
            // The page it is on, and that page's place in `screen`'s
            // stack (`None`: another stack, ranked last).
            let mut k = k;
            let mut page = NO_KEY;
            while k != NO_KEY {
                if k == screen {
                    return None;
                }
                let n = &self.nodes[k as usize];
                if page == NO_KEY && n.kind == super::Kind::Screen {
                    page = k;
                }
                k = n.parent;
            }
            if page == NO_KEY || stack == NO_KEY || self.nodes[page as usize].parent != stack {
                return Some(None);
            }
            let children = &self.nodes[stack as usize].children;
            let at = children.iter().position(|&c| c == page)?;
            let top = children.iter().position(|&c| c == screen)?;
            Some((at < top).then_some(at))
        };
        self.shared
            .views
            .iter()
            .filter(|(_, s)| s.key.as_deref() == Some(name))
            .filter_map(|(&k, _)| {
                // Laid out (a view scrolled away still counts: the page
                // zooms back into it once the system scrolls it in).
                self.window_frame_unclipped(k)?;
                Some((below(k)?, std::cmp::Reverse(k), k))
            })
            .max()
            .map(|(_, _, k)| self.nodes[k as usize].id)
    }

    pub(super) fn dialog_zoom_target(&self, name: &str, dialog: NodeId) -> Option<NodeId> {
        self.shared.views.iter().find_map(|(&k, shared)| {
            (shared.key.as_deref() == Some(name)
                && self.shared_root(k) == dialog
                && self.window_frame_unclipped(k).is_some())
            .then(|| self.nodes[k as usize].id)
        })
    }

    /// Shared element `name` was keyed, re-keyed or let go: the pages and dialogs
    /// zooming from that key send their options again.
    pub(super) fn zoom_sources_changed(&mut self, name: &str) {
        let pages: Vec<Key> = self
            .shared
            .zooming
            .iter()
            .copied()
            .filter(|&k| {
                self.nodes[k as usize]
                    .root
                    .as_ref()
                    .is_some_and(|r| r.zoom_transition.as_deref() == Some(name))
            })
            .collect();
        for k in pages {
            if !self.shared.zoom_changed.contains(&k) {
                self.shared.zoom_changed.push(k);
            }
        }
    }

    /// Pages and dialogs whose zoom source may have changed in this commit send
    /// their options again: after layout, so a view keyed in this commit
    /// is placed (and mounted earlier in the batch).
    pub(super) fn send_zoom_sources(&mut self) {
        for k in std::mem::take(&mut self.shared.zoom_changed) {
            // Only live roots are zooming: a key of a released one may be
            // free.
            if !self.shared.zooming.contains(&k) {
                continue;
            }
            let node = &self.nodes[k as usize];
            if !node.created {
                continue;
            }
            let id = node.id;
            if node.kind == super::Kind::Modal {
                let config = self.modal_config(k, node.root.as_ref().unwrap());
                if let Some(MountItem::ModalConfig {
                    config: pending, ..
                }) = self
                    .mount
                    .iter_mut()
                    .find(|m| matches!(m, MountItem::ModalConfig { id: s, .. } if *s == id))
                {
                    *pending = config;
                } else {
                    self.mount.push(MountItem::ModalConfig { id, config });
                }
            } else if let Some(config) = self.screen_config(k) {
                self.mount
                    .retain(|m| !matches!(m, MountItem::ScreenConfig { id: s, .. } if *s == id));
                self.mount.push(MountItem::ScreenConfig {
                    id,
                    config: Box::new(config),
                });
            }
        }
    }

    /// The layout root `key` is in (a modal, an overlay, ...), or the
    /// window's root view. A page (`Screen`) is not one here: pages are
    /// laid out where their stack puts them.
    fn shared_root(&self, key: Key) -> NodeId {
        let mut k = self.nodes[key as usize].parent;
        while k != NO_KEY && k != self.root {
            let n = &self.nodes[k as usize];
            if n.kind.is_root() && n.kind != super::Kind::Screen {
                return n.id;
            }
            k = n.parent;
        }
        self.nodes[self.root as usize].id
    }

    /// Where `key` shows in the window: `None` when it does not (not laid
    /// out, a spare list cell, scrolled out of its viewport).
    fn window_frame(&self, key: Key) -> Option<Bounds<Points>> {
        self.window_frame_in(key, true)
    }

    /// `frame`, in the window, in the coordinates of `parent`'s children
    /// (through its scroll offset and zoom when it scrolls): `None` once
    /// it is not laid out. Tests cover the inverse directly; production
    /// callers project through [`Core::parent_transform`].
    #[cfg(test)]
    pub(super) fn in_parent(&self, parent: Key, frame: Bounds<Points>) -> Option<Bounds<Points>> {
        let transform = self.parent_transform(parent)?;
        Some(window_to_parent(transform, frame))
    }

    /// How `parent` projects its children's frames into the window,
    /// exactly as [`Core::window_frame_in`] applies them.
    fn parent_transform(&self, parent: Key) -> Option<ParentTransform> {
        if parent == NO_KEY || parent == self.root {
            return Some(ParentTransform {
                origin: point(px(0.0), px(0.0)),
                outer_zoom: 1.0,
                scroll_offset: (0.0, 0.0),
                zoom: 1.0,
            });
        }
        let node = self.nodes.get(parent as usize)?;
        let (frame, outer_zoom) = self.window_frame_with_zoom(parent, false)?;
        if !(outer_zoom.is_finite() && outer_zoom > 0.0) {
            return None;
        }
        let (scroll_offset, zoom) = if let Some(scroll) = node.scroll.as_deref()
            && !node.list.as_ref().is_some_and(|l| l.parent)
        {
            (self.content_offset(node, scroll), scroll.zoom)
        } else {
            ((0.0, 0.0), 1.0)
        };
        if !(zoom.is_finite() && zoom > 0.0) {
            return None;
        }
        Some(ParentTransform {
            origin: frame.origin,
            outer_zoom,
            scroll_offset,
            zoom,
        })
    }

    /// Where `key`'s frame lies in the window, its viewports not cutting
    /// it (the coordinates its children are placed in).
    pub(super) fn window_frame_unclipped(&self, key: Key) -> Option<Bounds<Points>> {
        self.window_frame_in(key, false)
    }

    fn window_frame_in(&self, key: Key, clip: bool) -> Option<Bounds<Points>> {
        self.window_frame_with_zoom(key, clip)
            .map(|(frame, _)| frame)
    }

    /// [`Core::window_frame_in`], with the product of the zoom scales it
    /// applied (those of the scroll views around `key`, `key` itself not
    /// included: its children's coordinates are inside it).
    fn window_frame_with_zoom(&self, key: Key, clip: bool) -> Option<(Bounds<Points>, f32)> {
        let node = &self.nodes[key as usize];
        if !node.created || node.spare || !valid(&node.frame) {
            return None;
        }
        let mut frame = node.frame;
        let mut zoom = 1.0;
        let mut k = node.parent;
        // The window's root is at its origin.
        while k != NO_KEY && k != self.root {
            let n = &self.nodes[k as usize];
            if n.spare || !valid(&n.frame) {
                return None;
            }
            if let Some(scroll) = n.scroll.as_deref()
                && !n.list.as_ref().is_some_and(|l| l.parent)
            {
                let (x, y) = self.content_offset(n, scroll);
                let z = scroll.zoom;
                zoom *= z;
                frame.origin = point(px(frame.origin.x.0 * z - x), px(frame.origin.y.0 * z - y));
                frame.size.width = px(frame.size.width.0 * z);
                frame.size.height = px(frame.size.height.0 * z);
                if clip
                    && (frame.origin.x.0 + frame.size.width.0 <= 0.0
                        || frame.origin.y.0 + frame.size.height.0 <= 0.0
                        || frame.origin.x.0 >= n.frame.size.width.0
                        || frame.origin.y.0 >= n.frame.size.height.0)
                {
                    return None;
                }
            }
            // A cell's frame is where its list placed it.
            frame.origin += n.frame.origin;
            k = n.parent;
        }
        Some((frame, zoom))
    }
}

/// `frame` of a child, projected through `transform` into the window.
fn parent_to_window(transform: ParentTransform, frame: Bounds<Points>) -> Bounds<Points> {
    let (dx, dy) = transform.scroll_offset;
    let z = transform.zoom;
    let x = frame.origin.x.0 * z - dx;
    let y = frame.origin.y.0 * z - dy;
    let width = frame.size.width.0 * z;
    let height = frame.size.height.0 * z;
    let outer = transform.outer_zoom;
    Bounds {
        origin: point(
            px(transform.origin.x.0 + x * outer),
            px(transform.origin.y.0 + y * outer),
        ),
        size: size(px(width * outer), px(height * outer)),
    }
}

/// `frame` in the window, projected back through `transform` into the
/// parent's children's coordinates: the exact inverse of
/// [`parent_to_window`].
fn window_to_parent(transform: ParentTransform, frame: Bounds<Points>) -> Bounds<Points> {
    let outer = transform.outer_zoom;
    let mut x = (frame.origin.x.0 - transform.origin.x.0) / outer;
    let mut y = (frame.origin.y.0 - transform.origin.y.0) / outer;
    let mut width = frame.size.width.0 / outer;
    let mut height = frame.size.height.0 / outer;
    let (dx, dy) = transform.scroll_offset;
    let z = transform.zoom;
    x = (x + dx) / z;
    y = (y + dy) / z;
    width /= z;
    height /= z;
    Bounds {
        origin: point(px(x), px(y)),
        size: size(px(width), px(height)),
    }
}

/// The style transition (opacity and corners) running as `t` does.
fn style_transition(t: &LayoutTransition) -> Transition {
    let (easing, spring) = match t.curve {
        LayoutCurve::Linear => ([0.0, 0.0, 1.0, 1.0], None),
        LayoutCurve::EaseIn => ([0.42, 0.0, 1.0, 1.0], None),
        LayoutCurve::EaseOut => ([0.0, 0.0, 0.58, 1.0], None),
        LayoutCurve::Bezier(b) => (b, None),
        LayoutCurve::Spring(s) => (Transition::EASE, Some(s)),
        _ => ([0.42, 0.0, 0.58, 1.0], None),
    };
    Transition {
        properties: TransitionProps(TransitionProps::OPACITY | TransitionProps::SHAPE),
        duration: t.run_ms(),
        delay: t.delay_ms,
        easing,
        spring,
    }
}

/// How long a move with `transition` lasts, delay included. A spring that
/// never settles, or a curve timed by the platform, lifts for its duration
/// or a second. NaN, infinite and negative delays count as none, as a
/// style transition's do; a finite one keeps its exact length, saturating
/// only where no `Duration` can hold it (a deadline that never comes).
fn settle_duration(transition: &LayoutTransition) -> std::time::Duration {
    let run = match transition.curve {
        LayoutCurve::Spring(spring) => spring.settle_ms(),
        _ => transition.duration_ms,
    };
    let run = if run > 0.0 && run.is_finite() {
        run
    } else {
        1000.0
    };
    let delay = if transition.delay_ms.is_finite() {
        transition.delay_ms.max(0.0)
    } else {
        0.0
    };
    let ms = f64::from(delay) + f64::from(run.min(10_000.0));
    std::time::Duration::try_from_secs_f64(ms / 1000.0).unwrap_or(std::time::Duration::MAX)
}

/// A frame inversion produced finite coordinates. `valid` is only the
/// not-yet-laid-out NaN check; an affine inversion can also overflow to
/// infinity, which must not reach the platform.
fn finite(r: &Bounds<Points>) -> bool {
    valid(r)
        && r.origin.x.0.is_finite()
        && r.origin.y.0.is_finite()
        && r.size.width.0.is_finite()
        && r.size.height.0.is_finite()
}

/// Whether two frames are the same within the rounding a zoomed window
/// round trip can carry. Beyond it the move is real; below it native
/// interpolation could not show a difference.
fn same_frame(a: &Bounds<Points>, b: &Bounds<Points>) -> bool {
    const EPSILON: f32 = 0.001;
    (a.origin.x.0 - b.origin.x.0).abs() <= EPSILON
        && (a.origin.y.0 - b.origin.y.0).abs() <= EPSILON
        && (a.size.width.0 - b.size.width.0).abs() <= EPSILON
        && (a.size.height.0 - b.size.height.0).abs() <= EPSILON
}

/// The smallest bounds holding `a` and `b`.
fn union(a: &Bounds<Points>, b: &Bounds<Points>) -> Bounds<Points> {
    let (x0, y0) = (
        a.origin.x.0.min(b.origin.x.0),
        a.origin.y.0.min(b.origin.y.0),
    );
    let x1 = (a.origin.x.0 + a.size.width.0).max(b.origin.x.0 + b.size.width.0);
    let y1 = (a.origin.y.0 + a.size.height.0).max(b.origin.y.0 + b.size.height.0);
    Bounds {
        origin: point(px(x0), px(y0)),
        size: size(px(x1 - x0), px(y1 - y0)),
    }
}

/// Whether `outer` holds `inner` (to half a point: layout rounds).
fn contains(outer: &Bounds<Points>, inner: &Bounds<Points>) -> bool {
    const SLACK: f32 = 0.5;
    inner.origin.x.0 >= outer.origin.x.0 - SLACK
        && inner.origin.y.0 >= outer.origin.y.0 - SLACK
        && inner.origin.x.0 + inner.size.width.0 <= outer.origin.x.0 + outer.size.width.0 + SLACK
        && inner.origin.y.0 + inner.size.height.0 <= outer.origin.y.0 + outer.size.height.0 + SLACK
}

/// A frame layout gave (not NaN, as before the first layout).
fn valid(r: &Bounds<Points>) -> bool {
    !(r.origin.x.0.is_nan()
        || r.origin.y.0.is_nan()
        || r.size.width.0.is_nan()
        || r.size.height.0.is_nan())
}
