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
    geometry::{Bounds, Points, point, px, size},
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
    /// The pages with an `ios={{ zoomTransition }}` key.
    pub(super) zooming: Vec<Key>,
    /// Of those, the ones whose source may have changed in this commit.
    pub(super) zoom_changed: Vec<Key>,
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
                    inside.extend(node.children.iter().rev());
                }
                let style = self.mounted_view_style(k);
                self.shared.leaving.push(Leaving {
                    name,
                    frame,
                    ancestors,
                    id,
                    subtree,
                    taken,
                    style,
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
            let Some(at) = leaving.iter().position(|l| &l.name == name) else {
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
            let parent = node.parent;
            let Some(origin) = (if parent == NO_KEY || parent == self.root {
                Some(point(px(0.0), px(0.0)))
            } else {
                self.window_frame_unclipped(parent).map(|b| b.origin)
            }) else {
                continue;
            };
            let start = Bounds {
                origin: point(from.origin.x - origin.x, from.origin.y - origin.y),
                size: from.size,
            };
            if start == target {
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
            let to = self.window_frame_unclipped(key).unwrap_or(Bounds {
                origin: point(origin.x + target.origin.x, origin.y + target.origin.y),
                size: target.size,
            });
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
        let ms = settle_ms(transition);
        let executor = self.components.executor.clone();
        let settled = act_after(
            &executor,
            id,
            std::time::Duration::from_secs_f32(ms / 1000.0),
            Action::SharedSettled(id),
        );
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
        let (Some(start), Some(end)) = (
            self.in_parent(host, old.frame),
            self.in_parent(host, bounds),
        ) else {
            return Vec::new();
        };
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

    /// The view a page `screen` zooms from (`ios={{ zoomTransition }}`):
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

    /// Shared element `name` was keyed, re-keyed or let go: the pages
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

    /// The pages whose zoom source may have changed in this commit send
    /// their options again: after layout, so a view keyed in this commit
    /// is placed (and mounted earlier in the batch).
    pub(super) fn send_zoom_sources(&mut self) {
        for k in std::mem::take(&mut self.shared.zoom_changed) {
            // Only live pages are zooming: a key of a released one may be
            // free.
            if !self.shared.zooming.contains(&k) {
                continue;
            }
            let node = &self.nodes[k as usize];
            if !node.created {
                continue;
            }
            let id = node.id;
            if let Some(config) = self.screen_config(k) {
                self.mount
                    .retain(|m| !matches!(m, MountItem::ScreenConfig { id: s, .. } if *s == id));
                self.mount.push(MountItem::ScreenConfig {
                    id,
                    config: Box::new(config),
                });
            }
        }
    }

    /// Where `key` shows in the window: `None` when it does not (not laid
    /// out, a spare list cell, scrolled out of its viewport).
    fn window_frame(&self, key: Key) -> Option<Bounds<Points>> {
        self.window_frame_in(key, true)
    }

    /// `frame`, in the window, in the coordinates of `parent`'s children
    /// (its key and id: through its scroll offset and zoom when it
    /// scrolls): `None` once it is released or not laid out.
    fn in_parent(
        &self,
        (parent, id): (Key, NodeId),
        frame: Bounds<Points>,
    ) -> Option<Bounds<Points>> {
        if parent == NO_KEY || parent == self.root {
            return Some(frame);
        }
        let node = self.nodes.get(parent as usize)?;
        if node.id != id {
            return None;
        }
        let o = self.window_frame_unclipped(parent)?.origin;
        let (mut x, mut y) = (frame.origin.x.0 - o.x.0, frame.origin.y.0 - o.y.0);
        let mut size = frame.size;
        if let Some(scroll) = node.scroll.as_deref()
            && !node.list.as_ref().is_some_and(|l| l.parent)
        {
            let (dx, dy) = self.content_offset(node, scroll);
            let z = if scroll.zoom > 0.0 { scroll.zoom } else { 1.0 };
            x = (x + dx) / z;
            y = (y + dy) / z;
            size.width = px(size.width.0 / z);
            size.height = px(size.height.0 / z);
        }
        Some(Bounds {
            origin: point(px(x), px(y)),
            size,
        })
    }

    /// Where `key`'s frame lies in the window, its viewports not cutting
    /// it (the coordinates its children are placed in).
    pub(super) fn window_frame_unclipped(&self, key: Key) -> Option<Bounds<Points>> {
        self.window_frame_in(key, false)
    }

    fn window_frame_in(&self, key: Key, clip: bool) -> Option<Bounds<Points>> {
        let node = &self.nodes[key as usize];
        if !node.created || node.spare || !valid(&node.frame) {
            return None;
        }
        let mut frame = node.frame;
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
        Some(frame)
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

/// How long a move with `transition` lasts, in milliseconds, delay
/// included. A spring that never settles, or a curve timed by the
/// platform, lifts for its duration or a second.
fn settle_ms(transition: &LayoutTransition) -> f32 {
    let run = match transition.curve {
        LayoutCurve::Spring(spring) => spring.settle_ms(),
        _ => transition.duration_ms,
    };
    let run = if run > 0.0 && run.is_finite() {
        run
    } else {
        1000.0
    };
    transition.delay_ms.max(0.0) + run.min(10_000.0)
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
