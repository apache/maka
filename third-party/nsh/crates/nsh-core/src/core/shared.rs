//! Shared elements (`sharedElement`, `View::shared_element`): a view that
//! leaves and a view that comes in the same commit carrying the same key
//! are one element moving. The new view starts at the frame the old one
//! showed at and moves to its own with its `sharedTransition` (a layout
//! animation of its frame, `layout_scope.rs`'s), natively, as Compose's
//! `sharedElement` and Framer Motion's `layoutId` do, its corners going
//! from the old one's to its own.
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
//! its bounds move the same way, and the content crossfades: the old one
//! fades out (a layout animation's delete phase) moving onto the new
//! bounds while the new one goes from the old one's corners to its own, as
//! Compose's `sharedBounds` does. The old one is drawn from the first frame
//! where it showed, above the views around it, also when it leaves with a
//! view it was in, and its deletion waits until the move settles. When
//! both ends fill their bounds with an opaque background and a view
//! holding both can draw the old one as it showed (nothing between them
//! clips it or places it apart, as a scroll view or a list does), the old
//! one is drawn over the new one, which shows at once beneath it: what is
//! behind never comes through halfway. Otherwise the new one fades in as
//! the old one fades out, and the nearest view the old one was in that
//! stays holds it.
//!
//! Its content follows the moving bounds as its `sharedResize` says. By
//! default it is laid out at both ends and each view in it moves from one
//! layout to the other in the same layout animation (`shared_layout.rs`).
//! Otherwise it is laid out for where it goes (the old view of a
//! `sharedBounds` pair keeps its own) and clipped to the bounds, or scaled
//! to them, evenly and filling their width (Compose's `ScaleToBounds`): the
//! batch says so with a `MountItem::FrameContent` before the frame that
//! moves it; the platform clips and scales on the frames it draws the move
//! on, and the content shows as its style says once the move settles. The
//! core does nothing per frame.
//!
//! A shared element inside another one moving in the same commit (a photo
//! in a card opening as its detail) starts where its pair showed relative
//! to where the outer one starts, so the two moves add up to its own; the
//! outer one's content leaves it out.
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
//! A move interrupted (the pair changes places again on its way) goes on
//! from where it shows. The core only knows where the old view was going, so
//! the new one's move starts there, and a [`MountItem::FrameFrom`] tells the
//! platform to start it as far off as the old one shows, at its speeds. The
//! views in its content start as its old content showed: between their
//! layouts at the sizes the old move goes from and to.
//!
//! A key is unique within its scope (`sharedScope`, `View::shared_scope`):
//! the nearest scope set around a view, the view included, or none. Views
//! pair, a hero finds its source and a zooming page its own, only with the
//! same key in the same scope and layout root. Scopes are names, not places
//! in the tree, so a pushed page refers to a list's scope by setting it too.
//! A scope only separates keys: setting or changing one moves nothing.
//!
//! A pop the platform makes itself (a back gesture following the finger)
//! cannot wait for JS: a hero page sends its pairs ahead
//! ([`crate::ScreenConfig::hero_links`], by the rule of the core's own pop,
//! looked for again only when a key, a scope or its stack changes), the
//! platform moves them, and a page it says it popped so
//! ([`Core::heroes_returned`]) moves nothing back when it is taken out.
//!
//! Nothing runs while no view carries a key: the keys are kept beside the
//! nodes, removing a view looks at them only while there is one (or a
//! move still lifts views), and the commit returns at once on empty lists.
//! While no view sets a scope, a keyed view's scope costs one look at an
//! empty table.

use std::{cmp::Ordering, sync::Arc};

use rustc_hash::FxHashMap;

use super::{Core, Key, Kind, NO_KEY, shared_layout::Content};
use crate::{
    FrameCarry, HeroLink, LayoutAnimation, LayoutCurve, LayoutProperty, LayoutTransition,
    MountItem, NodeId, SharedResize, Transition, TransitionProps,
    element::task::{Action, Task, act_after},
    geometry::{Axis, Bounds, Point, Points, Size, point, px, size},
    style::ViewStyle,
    text::TextEngine,
};

/// The `zIndex` a moving shared element and the views it is in take: above
/// any an app gives, below the built-in scroll bars (`stack_rank`). Moves
/// that start together take the values below it ([`is_lifted`]), by the
/// size they end at and with one starting inside another and moving on its
/// own above that one, so that one view's lifted siblings do not cover the
/// other.
pub(super) const LIFTED: i32 = i32::MAX - 1;

/// How many values below [`LIFTED`] the moves of one commit take.
const LIFTED_RANKS: i32 = 1024;

/// Whether `z` is a `zIndex` a shared element's move gave.
pub(super) fn is_lifted(z: i32) -> bool {
    z > LIFTED - LIFTED_RANKS && z <= LIFTED
}

/// What a view that is a shared element holds.
#[derive(Debug, Default)]
pub(super) struct Shared {
    /// Its key; `None` while only its transition is set.
    key: Option<Arc<str>>,
    /// How it moves from where its pair showed; `None`: the default.
    transition: Option<LayoutTransition>,
    /// Keyed with `sharedBounds`: its content crossfades with its pair's.
    bounds: bool,
    /// How its content follows its bounds while it moves.
    pub(super) resize: SharedResize,
}

impl Shared {
    /// Nothing is set but defaults: the view is no longer kept.
    fn unset(&self) -> bool {
        self.key.is_none() && self.transition.is_none() && self.resize == SharedResize::default()
    }
}

/// A keyed view taken out in this commit.
#[derive(Debug)]
struct Leaving {
    name: Arc<str>,
    /// Where it showed in the window (once the move it makes ends).
    frame: Bounds<Points>,
    /// The zoom it showed at there: that of the scroll views around it.
    zoom: f32,
    /// It leaves on its way: the size its content moves from, in its parent.
    moved_from: Option<Size<Points>>,
    /// What moves it: itself and the views around it on their way, each with
    /// the zoom around that one.
    movers: Movers,
    /// The views it was in (key and id), its parent first: for
    /// `sharedBounds`, the first still in the window after the commit
    /// holds it while it fades.
    ancestors: Vec<(Key, NodeId)>,
    /// Its key as it left, to find it among another's `ancestors`.
    key: Key,
    id: NodeId,
    /// It and the views in it: their deletion waits for its fade.
    subtree: Vec<NodeId>,
    /// The view taken out with it in it (itself, or a view it was in).
    taken: NodeId,
    /// Its style as mounted (corners for `sharedBounds`).
    style: Box<ViewStyle>,
    /// It hides all that is behind its bounds ([`Core::covers_its_bounds`]).
    opaque: bool,
    /// Which of `ancestors` clip their children or place them on their own
    /// ([`Core::keeps_apart`], `sharedBounds`): it is drawn within the
    /// first of them still in the window ([`Core::holder_over`]).
    apart: Vec<usize>,
    /// How its content follows its bounds as it fades (`sharedBounds`).
    resize: SharedResize,
    /// Its content, with a copy of its layout, when it follows its bounds
    /// by its layout as it fades (`sharedBounds`, `shared_layout.rs`).
    content: Option<Content>,
    /// The layout root it was in ([`Core::shared_root`]).
    root: NodeId,
    /// Its scope ([`Core::shared_scope`]): taken as it leaves, while the
    /// views it was in are still around it.
    scope: Option<Arc<str>>,
    /// It leaves with a hero page being popped: the shared element of its
    /// key on the page below, which it goes back into.
    reverse: Option<NodeId>,
    /// It leaves with a hero page that moves nothing back: one that did not
    /// show ([`Core::page_place`]), such as one the platform popped itself
    /// and moved its heroes back from ([`Core::heroes_returned`]).
    stays: bool,
    /// Of such a hero, the view it would have gone back into: a hero popped
    /// above it in this commit, going back into it, goes on to that view.
    through: Option<NodeId>,
    /// The stack the hero page it leaves with was in: a source goes back
    /// from the hero of its own stack's page before one of another stack.
    stack: Option<Key>,
}

/// The order moves ending with `areas` stack in, the lowest first: the one
/// ending larger higher (equal ones by `tie`, the tree's order), and one
/// showing inside another as they start (`inside(i, j)`, a nesting: one
/// inside a view inside another is inside that one too) above that one, as
/// it showed. Those inside one view keep their order among themselves, as
/// do the others.
pub(super) fn stacking(
    areas: &[f32],
    tie: impl Fn(usize, usize) -> Ordering,
    inside: impl Fn(usize, usize) -> bool,
) -> Vec<usize> {
    let mut order: Vec<usize> = (0..areas.len()).collect();
    order.sort_by(|&a, &b| areas[a].total_cmp(&areas[b]).then_with(|| tie(a, b)));
    // From the top down, each one goes just above the highest of those it
    // shows inside: it lands among the ones already placed, under those of
    // them that come after it.
    for i in (0..order.len()).rev() {
        let v = order[i];
        if let Some(j) = (i + 1..order.len()).rev().find(|&j| inside(v, order[j])) {
            order.remove(i);
            order.insert(j, v);
        }
    }
    order
}

/// The `zIndex` each of the moves stacking in `order` ([`stacking`], with
/// `areas` and `inside`) lifts its views to, by move: from [`LIFTED`] down,
/// one value for those next to each other ending the same size, none of
/// them above another as it showed. Natively, views of one value stack in
/// tree order, the order `order` gives them; one that must go above
/// another of its size, or that comes between two such, takes a value of
/// its own.
pub(super) fn lift_ranks(
    order: &[usize],
    areas: &[f32],
    inside: impl Fn(usize, usize) -> bool,
) -> Vec<i32> {
    let mut ranks = vec![LIFTED; order.len()];
    let mut z = LIFTED;
    let mut rank: Vec<usize> = Vec::new();
    for &i in order.iter().rev() {
        if rank
            .first()
            .is_some_and(|&r| areas[r] != areas[i] || rank.iter().any(|&r| inside(r, i)))
        {
            z = (z - 1).max(LIFTED - LIFTED_RANKS + 1);
            rank.clear();
        }
        rank.push(i);
        ranks[i] = z;
    }
    ranks
}

/// Which of `n` moves start inside which (`inside(i, j)`, for
/// [`stacking`]): one that showed in another's view (`showed_in(i, j)`)
/// and moves on its own. One that also ends in the view of one it showed
/// in (`ends_in(i, j)`) is carried by that one and stays out of it all:
/// that depends on it alone, so the result stays a nesting.
pub(super) fn starting_inside(
    n: usize,
    showed_in: impl Fn(usize, usize) -> bool,
    ends_in: impl Fn(usize, usize) -> bool,
) -> impl Fn(usize, usize) -> bool {
    let carried: Vec<bool> = (0..n)
        .map(|i| (0..n).any(|k| k != i && showed_in(i, k) && ends_in(i, k)))
        .collect();
    move |i, j| i != j && !carried[i] && showed_in(i, j)
}

/// A shared element's move when it has no `sharedTransition`.
pub(crate) const DEFAULT_SHARED_TRANSITION: LayoutTransition =
    LayoutTransition::new(crate::LayoutCurve::EaseInEaseOut, 300.0);

/// The shared elements, kept beside the nodes (few views carry one).
#[derive(Debug, Default)]
pub(super) struct SharedElements {
    /// The views that carry a key or a transition.
    pub(super) views: FxHashMap<Key, Shared>,
    /// The views that set a scope (`sharedScope`), with it.
    pub(super) scopes: FxHashMap<Key, Arc<str>>,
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
    /// The hero pages whose links may have changed in this commit
    /// ([`crate::ScreenConfig::hero_links`]): sent again after layout when
    /// they did.
    pub(super) hero_changed: Vec<Key>,
    /// Of those, the ones out of the window when they were to look (taken
    /// out with a view they are in): they look once views are inserted
    /// again ([`Core::hero_pages_inserted`]).
    pub(super) hero_detached: Vec<Key>,
    /// The hero pages whose heroes the platform moved back into their
    /// sources itself, by node id ([`Core::heroes_returned`]): taking one
    /// out moves none of them again.
    pub(super) returned: Vec<NodeId>,
    /// The stacks pages left in this commit, with the page each showed
    /// before the first one left ([`Core::shown_page`]).
    popped_from: Vec<(Key, Option<Key>)>,
    /// How many keyed views were noted leaving: a view is noted once
    /// however it is taken out (tests).
    #[cfg(test)]
    pub(super) noted_leaving: usize,
}

/// The shared elements moving in this commit, for those inside them.
#[derive(Debug, Default)]
struct Moving {
    /// The views paired in this commit (sorted), when there are several.
    paired: Vec<Key>,
    /// Where each of those that moves starts, in the window, and whether
    /// it scales its content (`SharedResize::Scale`).
    starts: FxHashMap<Key, (Point<Points>, bool)>,
    /// Where the views of their content start (their frames).
    content: FxHashMap<Key, Bounds<Points>>,
    /// What moved the old view of each that starts on its way.
    movers: FxHashMap<Key, Movers>,
    /// The `zIndex` each lifts its views to, by key (sorted), when there
    /// are several: the larger a view ends, the higher, and one starting
    /// inside another's pair and moving on its own higher than that one.
    lifts: Vec<(Key, i32)>,
    /// The `sharedBounds` pairs, crossfading once all have moved.
    fades: Vec<Fade>,
    /// The moves going on with one interrupted ([`MountItem::FrameFrom`]):
    /// what starts the batch.
    carried: Vec<MountItem>,
}

impl Moving {
    /// The `zIndex` the move of `key` lifts its views to.
    fn z(&self, key: Key) -> i32 {
        self.lifts
            .binary_search_by_key(&key, |&(k, _)| k)
            .map_or(LIFTED, |at| self.lifts[at].1)
    }
}

/// A `sharedBounds` pair's crossfade: the new view `id` (`key`) and its
/// pair's old view, which moves onto `bounds` (the new view's, in the
/// window) with `transition`.
#[derive(Debug)]
struct Fade {
    key: Key,
    id: NodeId,
    old: Leaving,
    bounds: Bounds<Points>,
    transition: LayoutTransition,
}

/// Where the old view of a `sharedBounds` pair is drawn over its pair
/// ([`Core::holder_over`]).
#[derive(Debug, Clone, Copy)]
struct Holder {
    key: Key,
    id: NodeId,
    /// The view it goes before in it, if any.
    before: Option<NodeId>,
}

/// The views on their way that move a view, itself first when it is one,
/// each with the zoom around it.
type Movers = Vec<(NodeId, f32)>;

/// A shared element moving: what it lifts until its timer fires.
#[derive(Debug)]
struct Move {
    /// The size its content moves from.
    from: Size<Points>,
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
                if let Some(old) = old {
                    if !self.shared.zooming.is_empty() {
                        self.zoom_sources_changed(&old);
                    }
                    if !self.shared.heroes.is_empty() {
                        self.hero_keys_changed(key, &old);
                    }
                }
                let Some(s) = self.shared.views.get_mut(&key) else {
                    return;
                };
                s.bounds = false;
                if s.unset() {
                    self.shared.views.remove(&key);
                }
            }
            return;
        };
        let s = self.shared.views.entry(key).or_default();
        let rebounded = s.bounds != bounds && s.key.is_some();
        s.bounds = bounds;
        if rebounded && !self.shared.heroes.is_empty() {
            self.hero_keys_changed(key, &shared);
        }
        let s = self.shared.views.entry(key).or_default();
        if s.key.as_ref() != Some(&shared) {
            let old = s.key.replace(shared.clone());
            let id = self.nodes[key as usize].id;
            self.shared.entering.push((key, id));
            if !self.shared.zooming.is_empty() {
                if let Some(old) = &old {
                    self.zoom_sources_changed(old);
                }
                self.zoom_sources_changed(&shared);
            }
            if !self.shared.heroes.is_empty() {
                if let Some(old) = &old {
                    self.hero_keys_changed(key, old);
                }
                self.hero_keys_changed(key, &shared);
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
                    if s.unset() {
                        self.shared.views.remove(&key);
                    }
                }
            }
        }
    }

    /// How the content of the shared element `key` follows its bounds
    /// while it moves.
    pub(super) fn set_shared_resize(&mut self, key: Key, resize: SharedResize) {
        // The links carry it: the pages linking this view send them again.
        if !self.shared.heroes.is_empty()
            && let Some(s) = self.shared.views.get(&key)
            && s.resize != resize
            && let Some(name) = s.key.clone()
        {
            self.hero_keys_changed(key, &name);
        }
        if resize != SharedResize::default() {
            self.shared.views.entry(key).or_default().resize = resize;
        } else if let Some(s) = self.shared.views.get_mut(&key) {
            s.resize = resize;
            if s.unset() {
                self.shared.views.remove(&key);
            }
        }
    }

    /// The views in `key` (itself included) have their keys in `scope`, or
    /// in the scope around it with none. Nothing moves; the pages zooming
    /// look for their sources again (any of them may name it).
    pub(super) fn set_shared_scope(&mut self, key: Key, scope: Option<Arc<str>>) {
        let changed = match scope {
            Some(scope) => match self.shared.scopes.insert(key, scope.clone()) {
                Some(old) => old != scope,
                None => true,
            },
            None => self.shared.scopes.remove(&key).is_some(),
        };
        if changed {
            self.zoom_scopes_changed();
            self.all_hero_links_changed();
        }
    }

    /// The scope of `key`'s shared element key: the nearest `sharedScope`
    /// set on it or around it, or none.
    pub(super) fn shared_scope(&self, key: Key) -> Option<&Arc<str>> {
        if self.shared.scopes.is_empty() {
            return None;
        }
        let mut k = key;
        while k != NO_KEY {
            if let Some(scope) = self.shared.scopes.get(&k) {
                return Some(scope);
            }
            k = self.nodes[k as usize].parent;
        }
        None
    }

    /// A scope was set, changed or let go: every page zooming may find
    /// another source (rare, so they all look again).
    fn zoom_scopes_changed(&mut self) {
        for &k in &self.shared.zooming {
            if !self.shared.zoom_changed.contains(&k) {
                self.shared.zoom_changed.push(k);
            }
        }
    }

    /// Whether a view could be an end of a shared element's move in this
    /// commit: some view carries a key or a transition, or a keyed view
    /// was taken out in it (released before what else changes in the
    /// commit is matched).
    pub(super) fn has_shared_ends(&self) -> bool {
        !self.shared.views.is_empty() || !self.shared.leaving.is_empty()
    }

    /// Whether view `key` shows with a shared element key.
    pub(super) fn has_shared_key(&self, key: Key) -> bool {
        self.shared.views.get(&key).is_some_and(|s| s.key.is_some())
    }

    /// View `key` is taken out of its parent: where the shared elements
    /// in its subtree show is noted for views coming with their keys in
    /// this commit.
    pub(super) fn shared_leaving(&mut self, key: Key) {
        // A view leaving one already taken out (being released with what
        // is in it, or a view JS took out before taking this one out of
        // it) does not show: what it holds was noted then, where it
        // showed; noted again, it would be where it is in that view. This
        // holds because every top-level view that shows but the root has
        // a parent (modals, overlays and screens are in the root): a
        // parent with none that is not the root is one taken out. A
        // top-level view out of the root (a window or overlay root of its
        // own) would have to change this.
        let parent = self.nodes[key as usize].parent;
        if parent != self.root
            && self
                .nodes
                .get(parent as usize)
                .is_some_and(|p| p.parent == NO_KEY)
        {
            return;
        }
        // A page leaving its stack changes what the pages left in it go
        // back into.
        if self.nodes[key as usize].kind == super::Kind::Screen && !self.shared.heroes.is_empty() {
            self.stack_changed(parent, key);
            if !self.shared.popped_from.iter().any(|(s, _)| *s == parent) {
                let shown = self.shown_page(parent);
                self.shared.popped_from.push((parent, shown));
            }
        }
        let taken = self.nodes[key as usize].id;
        let mut pending = vec![key];
        while let Some(k) = pending.pop() {
            for &c in &self.nodes[k as usize].children {
                if self.nodes.get(c as usize).is_some_and(|n| n.parent == k) {
                    pending.push(c);
                }
            }
            let Some((name, resize, bounds)) = self
                .shared
                .views
                .get(&k)
                .and_then(|s| Some((s.key.clone()?, s.resize, s.bounds)))
            else {
                continue;
            };
            // A source taken out (or moved elsewhere) goes back into no
            // hero: the hero pages with a hero of its key look again.
            if !self.shared.heroes.is_empty() {
                self.hero_keys_changed(NO_KEY, &name);
            }
            if let Some((frame, zoom)) = self.window_frame_with_zoom(k, true) {
                let id = self.nodes[k as usize].id;
                let moved_from = self.shared.moving.get(&id).map(|m| m.from);
                let mut ancestors = Vec::new();
                let mut apart = Vec::new();
                let mut a = self.nodes[k as usize].parent;
                while a != NO_KEY {
                    if bounds && self.keeps_apart(a) {
                        apart.push(ancestors.len());
                    }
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
                let opaque = bounds && self.covers_its_bounds(k, &style);
                let scope = self.shared_scope(k).cloned();
                // A page the platform popped itself took its heroes back
                // already.
                let page = if self.shared.heroes.is_empty() {
                    None
                } else {
                    self.hero_page(k, Some(key))
                };
                // Only the page that showed moves a source back: one the
                // platform popped did already, and one under another page
                // never showed its heroes.
                let place = page.and_then(|page| self.page_place(page));
                let stays = place.is_some_and(|(_, showed)| !showed);
                let back_to =
                    page.and_then(|page| self.hero_return(k, &name, scope.as_deref(), page));
                let (reverse, through) = if stays {
                    (None, back_to)
                } else {
                    (back_to, None)
                };
                let stack = place.map(|(stack, _)| stack);
                let root = self.shared_root(k);
                // Its layout goes with it before its pair is known: copied
                // now, to lay out at the size it fades into.
                let content =
                    (bounds && resize == SharedResize::Layout && !self.class_env.reduce_motion)
                        .then(|| self.shared_content(k, &[]))
                        .flatten();
                #[cfg(test)]
                {
                    self.shared.noted_leaving += 1;
                }
                self.shared.leaving.push(Leaving {
                    name,
                    frame,
                    zoom,
                    moved_from,
                    movers: self.movers(k),
                    ancestors,
                    key: k,
                    id,
                    subtree,
                    taken,
                    style,
                    opaque,
                    apart,
                    resize,
                    content,
                    root,
                    scope,
                    reverse,
                    stays,
                    through,
                    stack,
                });
            }
        }
    }

    /// View `key` is taken out of its parent: the hero pages taken out with
    /// it are popped, and their marks ([`Core::heroes_returned`]) spent,
    /// whether or not a view still carries a key then (after
    /// [`Core::shared_leaving`], which reads them).
    pub(super) fn hero_marks_spent(&mut self, key: Key) {
        let mut returned = std::mem::take(&mut self.shared.returned);
        returned.retain(|&id| self.key(id).is_ok_and(|page| !self.is_within(page, key)));
        self.shared.returned = returned;
    }

    /// Page `id` was popped by the platform itself
    /// ([`crate::ScreenConfig::hero_links`]): taking it out moves none of its
    /// heroes back, whether the platform moved them or not (one it did not
    /// move leaves with the page, and its source stays). Marked for the page
    /// a pop shows leaving when the platform ran its hero transition for it,
    /// and, always, for each page with links under that one when the pop
    /// takes several; only once the pop has completed, before the page's
    /// `Dismiss`; never when a back gesture starts or is cancelled. Ignored
    /// for a view that is not a hero page in the window (one the app took
    /// out already is popped: no later removal would spend it).
    #[doc(hidden)]
    pub fn heroes_returned(&mut self, id: NodeId) {
        let Ok(key) = self.key(id) else { return };
        if self.shared.heroes.contains(&key)
            && self.in_tree(key)
            && !self.shared.returned.contains(&id)
        {
            self.shared.returned.push(id);
        }
    }

    /// View `key` is released: forgotten.
    pub(super) fn shared_released(&mut self, key: Key) {
        // A page released after the shared element it zoomed from (in the
        // same commit) has no options left to send: its key is freed.
        self.shared.zooming.retain(|&k| k != key);
        self.shared.zoom_changed.retain(|&k| k != key);
        self.shared.heroes.retain(|&k| k != key);
        self.shared.hero_changed.retain(|&k| k != key);
        if !self.shared.hero_detached.is_empty() {
            self.shared.hero_detached.retain(|&k| k != key);
        }
        if let Some(name) = self.shared.views.remove(&key).and_then(|s| s.key) {
            if !self.shared.zooming.is_empty() {
                self.zoom_sources_changed(&name);
            }
            if !self.shared.heroes.is_empty() {
                self.hero_keys_changed(NO_KEY, &name);
            }
        }
        if !self.shared.scopes.is_empty() && self.shared.scopes.remove(&key).is_some() {
            self.zoom_scopes_changed();
            self.all_hero_links_changed();
        }
        let id = self.nodes[key as usize].id;
        if !self.shared.returned.is_empty() {
            self.shared.returned.retain(|&r| r != id);
        }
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
        if !self.shared.popped_from.is_empty() {
            self.shared.popped_from.clear();
        }
        if !self.shared.heroes.is_empty() {
            self.hero_pages_changed(&pushed);
        }
        let returning = if !self.shared.heroes.is_empty()
            || self.shared.leaving.iter().any(|l| l.reverse.is_some())
        {
            self.pair_heroes(&pushed)
        } else {
            Vec::new()
        };
        if self.shared.entering.is_empty() || self.shared.leaving.is_empty() {
            self.shared.entering.clear();
            for l in std::mem::take(&mut self.shared.leaving) {
                self.forget_leaving(l);
            }
            return;
        }
        let entering = std::mem::take(&mut self.shared.entering);
        let mut leaving = std::mem::take(&mut self.shared.leaving);
        let reduce = self.class_env.reduce_motion;
        // The pairs first: a view moving inside another one that moves
        // starts where its pair showed in that one as it starts, and that
        // one's content leaves it to move on its own.
        let mut pairs: Vec<(Key, NodeId, Leaving)> = Vec::new();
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
            let scope = self.shared_scope(key).map(|s| &**s);
            // No view pairs with a hero of a page that moves nothing back:
            // one the platform popped itself moved its source already, and
            // one that did not show never showed it. Of pages popped
            // together, only the one that showed is left, whichever the app
            // took out first; of pages of two stacks, the source's own goes
            // first.
            let back = returning.contains(&id);
            let fits = |l: &Leaving| {
                &l.name == name && l.root == root && l.scope.as_deref() == scope && !l.stays
            };
            let at = if back {
                let page = self.page_of(key);
                let home = (page != NO_KEY).then(|| self.nodes[page as usize].parent);
                let rank = |l: &Leaving| match l.stack {
                    None => 0,
                    Some(s) if Some(s) == home => 2,
                    Some(_) => 1,
                };
                let mut at: Option<usize> = None;
                for (i, l) in leaving.iter().enumerate() {
                    if fits(l) && at.is_none_or(|b| rank(l) > rank(&leaving[b])) {
                        at = Some(i);
                    }
                }
                at
            } else {
                leaving.iter().position(fits)
            };
            let Some(at) = at else {
                continue;
            };
            let old = leaving.swap_remove(at);
            if reduce {
                self.forget_leaving(old);
                continue;
            }
            pairs.push((key, id, old));
        }
        for l in leaving {
            self.forget_leaving(l);
        }
        if pairs.len() > 1 {
            // Outer ones first.
            pairs.sort_by_cached_key(|&(key, ..)| self.root_depth_of(key));
        }
        let mut moving = Moving::default();
        if pairs.len() > 1 {
            moving.paired = pairs.iter().map(|&(key, ..)| key).collect();
            moving.paired.sort_unstable();
            // Two moves crossing each other's containers lift views under
            // one parent: the one opening (ending larger) comes to the
            // front, as the view going back goes behind it, and one that
            // showed inside another's pair and moves on its own stays in
            // front of it. One that both showed and ends inside another's
            // pair is carried by it and keeps the size rule, as the hero
            // links leave it out. Equal sizes stack in the tree's order of
            // the new views, as the links do (`lift_ranks`).
            let areas: Vec<f32> = pairs.iter().map(|&(k, ..)| self.end_area(k)).collect();
            let inside = starting_inside(
                pairs.len(),
                |i, j| {
                    let outer = (pairs[j].2.key, pairs[j].2.id);
                    pairs[i].2.ancestors.contains(&outer)
                },
                |i, j| self.is_within(pairs[i].0, pairs[j].0),
            );
            let order = stacking(
                &areas,
                |a, b| self.tree_order(pairs[a].0, pairs[b].0),
                &inside,
            );
            let ranks = lift_ranks(&order, &areas, &inside);
            let mut lifts: Vec<(Key, i32)> = pairs
                .iter()
                .zip(ranks)
                .map(|(&(k, ..), z)| (k, z))
                .collect();
            lifts.sort_unstable_by_key(|&(k, _)| k);
            moving.lifts = lifts;
        }
        for (key, id, old) in pairs {
            self.move_shared(key, id, old, &mut moving);
        }
        let mut fades = std::mem::take(&mut moving.fades);
        if !moving.lifts.is_empty() {
            // The old views of the moves lifted higher go above the others,
            // as their new views do, those lifted as high in the new views'
            // tree order.
            fades.sort_by(|a, b| {
                moving
                    .z(a.key)
                    .cmp(&moving.z(b.key))
                    .then_with(|| self.tree_order(a.key, b.key))
            });
        }
        self.crossfades(fades, &mut moving);
        if !moving.carried.is_empty() {
            // Before the changes they are about: the platform reads what
            // moves before them.
            self.mount.splice(0..0, moving.carried);
        }
    }

    /// What moves `key`: itself and the views around it, those that are
    /// shared elements on their way.
    fn movers(&self, key: Key) -> Movers {
        let mut movers = Vec::new();
        if self.shared.moving.is_empty() {
            return movers;
        }
        let mut k = key;
        while k != NO_KEY && k != self.root {
            let id = self.nodes[k as usize].id;
            if self.shared.moving.contains_key(&id)
                && let Some((_, zoom)) = self.window_frame_with_zoom(k, false)
            {
                movers.push((id, zoom));
            }
            k = self.nodes[k as usize].parent;
        }
        movers
    }

    /// [`Core::movers`] that still move `key` once the batch is applied: a
    /// frame it gives one without an animation ends that one's move.
    fn movers_after(&self, key: Key) -> Movers {
        let mut movers = self.movers(key);
        if movers.is_empty() {
            return movers;
        }
        let mut animated = false;
        for m in &self.mount {
            match m {
                MountItem::LayoutAnimation(a) => animated = a.update.is_some(),
                MountItem::Frame { id, .. } if !animated => movers.retain(|(v, _)| v != id),
                _ => {}
            }
        }
        movers
    }

    /// How deep `key` is in the tree.
    fn root_depth_of(&self, key: Key) -> u32 {
        let mut depth = 0;
        let mut k = self.nodes[key as usize].parent;
        while k != NO_KEY {
            depth += 1;
            k = self.nodes[k as usize].parent;
        }
        depth
    }

    /// The order `a` and `b` draw in when lifted as high: in the view
    /// holding both, the one first among its children lower; a view holding
    /// the other lower than it.
    fn tree_order(&self, a: Key, b: Key) -> Ordering {
        let (da, db) = (self.root_depth_of(a), self.root_depth_of(b));
        let (mut x, mut y) = (a, b);
        for _ in db..da {
            x = self.nodes[x as usize].parent;
        }
        for _ in da..db {
            y = self.nodes[y as usize].parent;
        }
        if x == y {
            return da.cmp(&db);
        }
        loop {
            let (px, py) = (self.nodes[x as usize].parent, self.nodes[y as usize].parent);
            if px == py {
                if px == NO_KEY {
                    return Ordering::Equal;
                }
                let children = &self.nodes[px as usize].children;
                let at = |k: Key| children.iter().position(|&c| c == k);
                return at(x).cmp(&at(y));
            }
            (x, y) = (px, py);
        }
    }

    /// Frees what `old` kept for a fade it does not make.
    fn forget_leaving(&mut self, old: Leaving) {
        if let Some(content) = old.content {
            self.free_content(content);
        }
    }

    /// Shared element `key` (`id`) moves from where its pair `old` showed:
    /// its frames in the batch give way to the move, its content follows
    /// its bounds as its `sharedResize` says, and its corners go from its
    /// pair's to its own.
    fn move_shared(&mut self, key: Key, id: NodeId, old: Leaving, moving: &mut Moving) {
        let Some(s) = self.shared.views.get(&key) else {
            return self.forget_leaving(old);
        };
        let transition = s.transition.unwrap_or(DEFAULT_SHARED_TRANSITION);
        let bounds = s.bounds;
        let resize = s.resize;
        let from = old.frame;
        let node = &self.nodes[key as usize];
        let target = node.frame;
        let parent = node.parent;
        if !node.created || !valid(&target) {
            return self.forget_leaving(old);
        }
        let Some(transform) = self.parent_transform(parent) else {
            return self.forget_leaving(old);
        };
        // Carried by a shared element around it that moves too: it moves
        // within that one, which goes above its own siblings, and keeps
        // its place among the views next to it (as the text over a photo
        // stays over it).
        let (start, carrier) = match self.start_in_moving(parent, from, moving) {
            Some(Some((start, carrier))) => (start, Some(carrier)),
            // Scaled with the view it is in: it goes where that one's
            // content goes.
            Some(None) => return self.forget_leaving(old),
            None => (window_to_parent(transform, from), None),
        };
        // One on its way goes on even to where it was going. The view
        // carrying it starts off by what moved that one's old view.
        let around = match carrier {
            Some(carrier) => moving.movers.get(&carrier).cloned().unwrap_or_default(),
            None => self.movers_after(parent),
        };
        let into = transform.outer_zoom * transform.zoom;
        let before = moving.carried.len();
        carry_on(&mut moving.carried, id, &old, &old.movers, &around, into);
        if !finite(&start) || (same_frame(&start, &target) && moving.carried.len() == before) {
            moving.carried.truncate(before);
            return self.forget_leaving(old);
        }
        let zoom = old.zoom / into;
        if !old.movers.is_empty() {
            moving.movers.insert(key, old.movers.clone());
        }
        moving
            .starts
            .insert(key, (from.origin, resize == SharedResize::Scale));
        // Its content, laid out at both ends, moves from one layout to the
        // other (its views inside moving shared elements on their own).
        let mut morph = Vec::new();
        if resize == SharedResize::Layout
            && let Some(content) = self.shared_content(key, &moving.paired)
        {
            // Interrupted, the old content shows between its layouts at the
            // sizes its move goes from and to: so does this one's as it
            // starts, by how far its bounds are.
            let interrupted = old.moved_from.and_then(|from| {
                let width = from.width.0 - old.frame.size.width.0 / old.zoom;
                let height = from.height.0 - old.frame.size.height.0 / old.zoom;
                let (side, way) = if width.abs() >= height.abs() {
                    (Axis::Horizontal, width)
                } else {
                    (Axis::Vertical, height)
                };
                if way.abs() < 0.01 {
                    return None;
                }
                let at = size(px(from.width.0 * zoom), px(from.height.0 * zoom));
                Some((side, way, self.content_frames(&content, at)?))
            });
            if let Some(frames) = self.content_frames(&content, start.size) {
                // Only a shared element moving inside this one starts from
                // these (`start_in_moving`).
                let several = !moving.paired.is_empty();
                for (i, (v, at)) in content.views.iter().zip(frames).enumerate() {
                    if several {
                        moving.content.insert(v.key, at);
                    }
                    let shown = interrupted
                        .as_ref()
                        .map(|(side, way, frames)| (*side, *way, frames[i]))
                        .filter(|(.., from)| !same_frame(from, &at));
                    if let Some((side, way, from)) = shown {
                        moving.carried.push(MountItem::FrameFrom {
                            id: v.id,
                            from: old.id,
                            by: FrameCarry {
                                side: Some(side),
                                rates: [
                                    (from.origin.x.0 - at.origin.x.0) / way,
                                    (from.origin.y.0 - at.origin.y.0) / way,
                                    (from.size.width.0 - at.size.width.0) / way,
                                    (from.size.height.0 - at.size.height.0) / way,
                                ],
                            },
                        });
                    }
                    if shown.is_some() || !same_frame(&at, &v.frame) {
                        morph.push((v.id, at, v.frame));
                    }
                }
            }
            self.free_content(content);
        }
        // Its frames in the batch give way to the move: it starts at its
        // pair's at once, then moves to its own, and the batch's layout
        // animation resumes after it.
        let before = self.current_layout_animation();
        // A view with nothing of its own to show gets one of the platform's
        // all the same (`flatten.rs`): the move is that view's, for the next
        // to go on with.
        let style = self.mounted_view_style(key);
        if *style == ViewStyle::default() {
            self.mount.push(MountItem::ViewStyle { id, style });
        }
        if morph.is_empty() {
            self.mount
                .retain(|m| !matches!(m, MountItem::Frame { id: f, .. } if *f == id));
        } else {
            let mut ids: Vec<NodeId> = morph.iter().map(|&(v, ..)| v).collect();
            ids.push(id);
            ids.sort_unstable();
            self.mount.retain(
                |m| !matches!(m, MountItem::Frame { id: f, .. } if ids.binary_search(f).is_ok()),
            );
        }
        self.mount
            .push(MountItem::LayoutAnimation(LayoutAnimation::default()));
        self.mount.push(MountItem::Frame { id, frame: start });
        self.mount.extend(
            morph
                .iter()
                .map(|&(v, frame, _)| MountItem::Frame { id: v, frame }),
        );
        // Laid out for where it goes, the content of the other modes
        // follows the moving bounds: clipped to them, or scaled to them.
        if resize != SharedResize::Layout {
            self.mount.push(MountItem::FrameContent {
                id,
                resize,
                size: target.size,
            });
        }
        self.mount.push(MountItem::LayoutAnimation(LayoutAnimation {
            update: Some(transition),
            ..LayoutAnimation::default()
        }));
        self.mount.push(MountItem::Frame { id, frame: target });
        self.mount.extend(
            morph
                .iter()
                .map(|&(v, _, frame)| MountItem::Frame { id: v, frame }),
        );
        self.mount.push(MountItem::LayoutAnimation(before));
        // The window area it crosses: from its pair's frame to its own
        // (through its parent's scroll offset and zoom).
        let to = self
            .window_frame_unclipped(key)
            .unwrap_or_else(|| parent_to_window(transform, target));
        let path = carrier.is_none().then(|| union(&from, &to));
        let z = moving.z(key);
        // Its content moves from its layout at the start; along a side the
        // bounds were going to anyway, from where they came.
        let came = |start: Points, target: Points, from: Option<Points>| match from {
            Some(from) if (start.0 - target.0).abs() < 0.01 => px(from.0 * zoom),
            _ => start,
        };
        let from = size(
            came(
                start.size.width,
                target.size.width,
                old.moved_from.map(|s| s.width),
            ),
            came(
                start.size.height,
                target.size.height,
                old.moved_from.map(|s| s.height),
            ),
        );
        self.lift_shared(key, id, from, path, z, &transition);
        // Its pair's old view moves onto its bounds while it fades, once
        // every move of the commit has lifted its views (`crossfades`); a
        // shared element's corners go from its pair's to its own.
        if bounds {
            moving.fades.push(Fade {
                key,
                id,
                old,
                bounds: to,
                transition,
            });
        } else {
            self.morph_corners(key, id, &old, transition);
            self.forget_leaving(old);
        }
    }

    /// The `sharedBounds` pairs of the commit crossfade, after every move
    /// lifted its views: no lift puts a view back over an old one.
    fn crossfades(&mut self, fades: Vec<Fade>, moving: &mut Moving) {
        for f in fades {
            let fading = self.crossfade(f.key, f.id, &f.old, f.bounds, f.transition, moving);
            self.forget_leaving(f.old);
            if fading.is_empty() {
                continue;
            }
            match self.shared.moving.get_mut(&f.id) {
                Some(m) => m.fading = fading,
                None => self
                    .mount
                    .extend(fading.into_iter().map(|id| MountItem::Delete { id })),
            }
        }
    }

    /// Where a shared element in `parent` starts, from where its pair
    /// showed (`from`, in the window), when a view around it moves in this
    /// commit too: relative to where that view starts, through the frames
    /// its content starts at. `None` when none around it moves (or a scroll
    /// view between them is zoomed): its parent stays where it is.
    /// `Some(None)` when that view scales its content: this one is scaled
    /// with it and does not move on its own. Else where, and that view.
    fn start_in_moving(
        &self,
        parent: Key,
        from: Bounds<Points>,
        moving: &Moving,
    ) -> Option<Option<(Bounds<Points>, Key)>> {
        if moving.starts.is_empty() {
            return None;
        }
        let (mut x, mut y) = (0.0f32, 0.0f32);
        let mut k = parent;
        loop {
            if k == NO_KEY || k == self.root {
                return None;
            }
            if let Some(&(at, scales)) = moving.starts.get(&k) {
                if scales {
                    return Some(None);
                }
                x += at.x.0;
                y += at.y.0;
                break;
            }
            let n = &self.nodes[k as usize];
            let frame = moving.content.get(&k).copied().unwrap_or(n.frame);
            x += frame.origin.x.0;
            y += frame.origin.y.0;
            let up = n.parent;
            if up != NO_KEY
                && let Some(p) = self.nodes.get(up as usize)
                && let Some(scroll) = p.scroll.as_deref()
                && !p.list.as_ref().is_some_and(|l| l.parent)
            {
                if scroll.zoom != 1.0 {
                    return None;
                }
                let (dx, dy) = self.content_offset(p, scroll);
                x -= dx;
                y -= dy;
            }
            k = up;
        }
        let start = Bounds {
            origin: point(px(from.origin.x.0 - x), px(from.origin.y.0 - y)),
            size: from.size,
        };
        Some(Some((start, k)))
    }

    /// Shared element `id`'s corners go from its pair's (`old`) to its own
    /// with `transition`, as a `sharedBounds` pair's do.
    fn morph_corners(&mut self, key: Key, id: NodeId, old: &Leaving, transition: LayoutTransition) {
        let to = self.mounted_view_style(key);
        if to.border_radius == old.style.border_radius
            && to.corner_radius == old.style.corner_radius
        {
            return;
        }
        let mut start = to.clone();
        start.border_radius = old.style.border_radius;
        start.corner_radius = old.style.corner_radius;
        start.set_transition(None);
        let mut end = to;
        let mut t = style_transition(&transition);
        t.properties = TransitionProps(TransitionProps::SHAPE);
        end.set_transition(Some(t));
        self.mount
            .retain(|m| !matches!(m, MountItem::ViewStyle { id: v, .. } if *v == id));
        self.mount.extend([
            MountItem::ViewStyle { id, style: start },
            MountItem::ViewStyle { id, style: end },
        ]);
    }

    /// The hero pairs of this commit (`animation="shared"`), as
    /// same-commit pairs: a shared element coming in with a page pushed
    /// on top of its stack pairs with the view of its key
    /// showing on the page below, which stays where it is (it is noted as
    /// leaving without leaving: nothing of it moves, fades or goes); a
    /// popped page's hero pairs with that view again, which then comes
    /// back from the hero's frame to its own, when that page showed. Before
    /// the pairing of the commit's own views, which then moves them.
    fn pair_heroes(&mut self, pushed: &[Key]) -> Vec<NodeId> {
        // Popped: the source comes back from where the hero showed. One
        // popped in this commit too (the hero of a page under it) passes it
        // on to the view that one goes back into.
        let leaving = &self.shared.leaving;
        let mut sources = Vec::new();
        let mut returning = Vec::new();
        for l in leaving {
            let Some(mut source) = l.reverse else {
                continue;
            };
            let mut hops = 0;
            let k = loop {
                if let Ok(k) = self.key(source)
                    && self.in_tree(k)
                {
                    break Some(k);
                }
                // A target may be a view in another stack: two stacks taken
                // out together can point at each other, so the walk ends
                // after as many steps as there are views leaving.
                hops += 1;
                let next = (hops <= leaving.len())
                    .then(|| leaving.iter().find(|n| n.id == source))
                    .flatten()
                    .and_then(|n| n.reverse.or(n.through));
                match next {
                    Some(next) => source = next,
                    None => break None,
                }
            };
            let Some(k) = k else { continue };
            if !returning.contains(&source) {
                returning.push(source);
            }
            if !self.shared.entering.iter().any(|&(_, id)| id == source)
                && !sources.iter().any(|&(_, id)| id == source)
            {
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
            let scope = self.shared_scope(key).cloned();
            // A view of its key leaving in this commit pairs with it
            // instead, only within its root and scope: one leaving a
            // dialog, or another scope, leaves the hero to its source. A
            // hero that moves nothing back pairs with nothing, so it
            // leaves the pushed hero to its source too.
            let root = self.shared_root(key);
            if self
                .shared
                .leaving
                .iter()
                .any(|l| l.name == name && l.root == root && l.scope == scope && !l.stays)
            {
                continue;
            }
            let Some(source) = self.shared_source(&name, scope.as_deref(), page) else {
                continue;
            };
            let Ok(sk) = self.key(source) else { continue };
            // Showing: one scrolled away pairs with nothing.
            let Some((frame, zoom)) = self.window_frame_with_zoom(sk, true) else {
                continue;
            };
            virtual_leaving.push(Leaving {
                name,
                frame,
                zoom,
                moved_from: self.shared.moving.get(&source).map(|m| m.from),
                movers: self.movers(sk),
                ancestors: Vec::new(),
                key: sk,
                id: source,
                subtree: Vec::new(),
                taken: source,
                style: self.mounted_view_style(sk),
                // It stays: nothing of it fades.
                opaque: false,
                apart: Vec::new(),
                resize: SharedResize::Clip,
                content: None,
                root: self.shared_root(sk),
                // The source's: it was found in the hero's scope.
                scope,
                reverse: None,
                stays: false,
                through: None,
                stack: None,
            });
        }
        self.shared.leaving.extend(virtual_leaving);
        returning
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

    /// Shared element `key` (`id`) starts moving from the size `from` with `transition` across
    /// `path` (in the window): it and the views it is in that `path` goes
    /// out of go above their siblings until it settles; with no `path`,
    /// none does (it moves inside another shared element that goes above). A view holding the
    /// whole path stays among its siblings, as the move covers none of
    /// them: when the large view opening out of a row of tiles moves while
    /// the tiles left in the row shift a little, the shifting tiles lift
    /// no more than themselves, and so never put the row back over the
    /// view the large one opens in (NSH #4247). The released views of its
    /// `sharedBounds` pair go in its [`Move`] afterwards (`crossfades`).
    fn lift_shared(
        &mut self,
        key: Key,
        id: NodeId,
        from: Size<Points>,
        path: Option<Bounds<Points>>,
        z: i32,
        transition: &LayoutTransition,
    ) {
        // A move it was still making gives way to this one.
        self.settle_shared(id);
        let mut lifts = Vec::new();
        let mut k = if path.is_some() { key } else { NO_KEY };
        while k != NO_KEY && k != self.root {
            if k != key
                && let Some(path) = &path
                && self
                    .window_frame_unclipped(k)
                    .is_some_and(|f| contains(&f, path))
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
            // Lifted higher by another move meanwhile: it stays there.
            let now = node.z_index;
            if now != z && !(is_lifted(now) && now > z) {
                self.set_shared_z(k, z);
            }
            k = parent;
        }
        let delay = settle_duration(transition);
        let executor = self.components.executor.clone();
        let settled = act_after(&executor, id, delay, Action::SharedSettled(id));
        self.shared.moving.insert(
            id,
            Move {
                from,
                lifts,
                fading: Vec::new(),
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
            if !is_lifted(self.nodes[k as usize].z_index) {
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

    /// `sharedBounds`: the old view moves onto `bounds` (the new view's, in
    /// the window) while it fades out, and the new view `id` goes from the
    /// old one's corners to its own, both with `transition`. When both
    /// cover their bounds and the old one can be drawn over the new one
    /// ([`Core::holder_over`]), the new one shows at once under the old one
    /// fading out, so that the two never let through what is behind them;
    /// otherwise the new one fades in as the old one fades out. `moving`:
    /// the commit's moves. Returns the old views whose deletion waits for
    /// the fade.
    fn crossfade(
        &mut self,
        key: Key,
        id: NodeId,
        old: &Leaving,
        bounds: Bounds<Points>,
        transition: LayoutTransition,
        moving: &mut Moving,
    ) -> Vec<NodeId> {
        let to = self.mounted_view_style(key);
        let over = (old.opaque && self.covers_its_bounds(key, &to))
            .then(|| self.holder_over(key, old, moving))
            .flatten();
        let Some((fading, over)) = self.fade_out(old, over, key, moving, bounds, transition) else {
            self.fade_in(id, old, to, transition);
            return Vec::new();
        };
        if over {
            self.morph_corners(key, id, old, transition);
        } else {
            self.fade_in(id, old, to, transition);
        }
        fading
    }

    /// The new view `id` of a `sharedBounds` pair fades in from its pair's
    /// corners to its own `to` style with `transition`.
    fn fade_in(
        &mut self,
        id: NodeId,
        old: &Leaving,
        to: Box<ViewStyle>,
        transition: LayoutTransition,
    ) {
        let mut start = to.clone();
        start.opacity = 0.0;
        start.border_radius = old.style.border_radius;
        start.corner_radius = old.style.corner_radius;
        start.set_transition(None);
        let mut end = to;
        end.set_transition(Some(style_transition(&transition)));
        self.mount
            .retain(|m| !matches!(m, MountItem::ViewStyle { id: v, .. } if *v == id));
        self.mount.extend([
            MountItem::ViewStyle { id, style: start },
            MountItem::ViewStyle { id, style: end },
        ]);
    }

    /// Where the old view of a `sharedBounds` pair goes to be drawn over
    /// its pair `key`, one of the commit's `moving`: in the nearest
    /// view holding both, natively too, below the views lifted higher by
    /// the other moves of the commit (`before`). `None` when the old view
    /// cannot be drawn there as it showed: a view between it, or its
    /// pair, and that one clips its children or places them on its own
    /// (a scroll view, a list, `overflow: hidden`, a page), that one is
    /// a list, a stack or a top-level view (the window's root, a page, a
    /// modal: overlays show in those, above their content), or another
    /// move lifts the view in it on either end's side above this one
    /// ([`Core::lifted_above`]).
    fn holder_over(&self, key: Key, old: &Leaving, moving: &Moving) -> Option<Holder> {
        let n = &self.nodes[key as usize];
        if !n.created || n.layout.is_none() || n.inline || n.is_overlay() || n.kind.is_root() {
            return None;
        }
        // The views the new one is in, up to the first keeping it apart.
        let mut around: Vec<Key> = Vec::new();
        let mut k = n.parent;
        while k != NO_KEY {
            around.push(k);
            if self.keeps_apart(k) {
                break;
            }
            k = self.nodes[k as usize].parent;
        }
        let live = |&(k, a): &(Key, NodeId)| self.key(a).is_ok_and(|key| key == k);
        let (at, &(holder, holder_id)) = old
            .ancestors
            .iter()
            .enumerate()
            .find(|&(_, ka)| live(ka) && around.contains(&ka.0))?;
        // The nearest view holding both, or none: never one further out.
        // One keeping the old view apart that went with it no longer clips
        // it; the first still in the window does.
        let within = old
            .apart
            .iter()
            .find(|&&i| live(&old.ancestors[i]) && self.in_tree(old.ancestors[i].0))
            .map_or(old.ancestors.len(), |&i| i + 1);
        if at >= within {
            return None;
        }
        // A page holds none: its native view holds bars of its own (a
        // toolbar, a page header) above its content, which the old view
        // would cover.
        let h = &self.nodes[holder as usize];
        if holder == self.root
            || !self.in_tree(holder)
            || !h.created
            || !h.kind.is_container()
            || h.kind.is_root()
            || h.root.is_some()
            || matches!(h.kind, Kind::List | Kind::Stack)
        {
            return None;
        }
        // The views in it that hold the new one and held the old one:
        // either lifted above this move by another, the old view would go
        // under its own pair, or start under the view it showed in.
        let above = |k: Key| self.lifted_above(k, key, moving);
        let new_side = match around.iter().position(|&k| k == holder) {
            Some(i) if i > 0 => around[i - 1],
            _ => key,
        };
        let old_side = at
            .checked_sub(1)
            .map(|i| old.ancestors[i])
            .filter(|ka| live(ka) && self.nodes[ka.0 as usize].parent == holder);
        if above(new_side) || old_side.is_some_and(|(k, _)| above(k)) {
            return None;
        }
        Some(Holder {
            key: holder,
            id: holder_id,
            before: self.under_lifted(holder, key, moving),
        })
    }

    /// Whether `k` is lifted above the move of the pair whose new view is
    /// `key`, one of the commit's `moving`, by another move: to a higher
    /// value, or to the same one holding the new view of a pair after it in
    /// the tree (moves lifted as high stack in tree order).
    fn lifted_above(&self, k: Key, key: Key, moving: &Moving) -> bool {
        let z = moving.z(key);
        let n = &self.nodes[k as usize];
        is_lifted(n.z_index)
            && (n.z_index > z
                || n.z_index == z
                    && !self.is_within(key, k)
                    && moving
                        .paired
                        .iter()
                        .any(|&p| p != key && self.is_within(p, k))
                    && self.tree_order(key, k) == Ordering::Less)
    }

    /// The lowest view in `holder`, natively, that another move lifts above
    /// the move of the pair whose new view is `key` ([`Core::lifted_above`]):
    /// the pair's old view goes before it, so that the pairs stack whole.
    fn under_lifted(&self, holder: Key, key: Key, moving: &Moving) -> Option<NodeId> {
        // A move alone in its commit lifts nothing above its own.
        if moving.lifts.is_empty() {
            return None;
        }
        self.nodes[holder as usize]
            .children
            .iter()
            .filter_map(|&c| {
                let n = &self.nodes[c as usize];
                (n.parent == holder && n.created && self.lifted_above(c, key, moving))
                    .then_some((n.z_index, n.id))
            })
            .min_by_key(|&(z, _)| z)
            .map(|(_, id)| id)
    }

    /// Whether `key` clips its children or places them on its own, apart
    /// from the views around it: an old `sharedBounds` view in it is not
    /// drawn out of it.
    fn keeps_apart(&self, key: Key) -> bool {
        let n = &self.nodes[key as usize];
        key == self.root
            || n.kind.is_root()
            || n.root.is_some()
            || n.is_overlay()
            || matches!(
                n.kind,
                Kind::Scroll | Kind::List | Kind::Cell | Kind::Stack | Kind::Screen | Kind::Modal
            )
            // An effect or a transition draws its children through it.
            || n.rare()
                .shader
                .as_ref()
                .is_some_and(|s| s.role != crate::shader::ShaderRole::Fill)
            || n.view_style.overflow_hidden
            || n.view_style
                .effects
                .as_deref()
                .is_some_and(|e| e.clip_path.is_some() || !e.mask_images.is_empty())
    }

    /// Whether `key`, drawn with `style` (as mounted), hides all that is
    /// behind its bounds: a solid background, fully opaque and
    /// untransformed, with nothing that lets the back through or cuts its
    /// shape (filters, masks, clip paths, blending, materials, a keyframe
    /// animation or an animated value bound to it).
    fn covers_its_bounds(&self, key: Key, style: &ViewStyle) -> bool {
        self.nodes[key as usize].rare().animated.is_empty()
            && style.background_color.0 & 0xff == 0xff
            && style.opacity >= 1.0
            && !style.hidden
            && style.transform.is_identity()
            && style.animation.is_none()
            && style.blend_mode == crate::BlendMode::Normal
            && style.glass_effect == crate::GlassEffect::None
            && style.backdrop_material == crate::BackdropMaterial::default()
            && style.macos_backdrop.is_none()
            && style.windows_backdrop.is_none()
            && style.effects.as_deref().is_none_or(|e| {
                e.filters.is_empty()
                    && e.backdrop_filters.is_empty()
                    && e.mask_images.is_empty()
                    && e.clip_path.is_none()
            })
    }

    /// The old view of a `sharedBounds` pair shows where it showed, above
    /// the views around it, and fades out while its frame moves onto
    /// `bounds` (in the window), its content following as its
    /// `sharedResize` says. The new
    /// view may start transparent, so until the old one is drawn nothing of
    /// the element would show: it is kept natively whether it was the view
    /// taken out or went with a view it was in. It goes in `over` when
    /// given ([`Core::holder_over`]), else in the nearest view it was in
    /// that stays in the window, below the views other moves of the commit
    /// (`moving`) lift above its pair's (`key`) unless that view places its
    /// children on its own ([`Core::keeps_apart`]), and the deletion of its
    /// views waits until the move settles, since a platform deleting a view
    /// ends its removal animation at once. Returns those views, and whether
    /// it went in `over`; `None` when it does not show.
    fn fade_out(
        &mut self,
        old: &Leaving,
        over: Option<Holder>,
        key: Key,
        moving: &mut Moving,
        bounds: Bounds<Points>,
        transition: LayoutTransition,
    ) -> Option<(Vec<NodeId>, bool)> {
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
                return None;
            }
        }
        let host = over.or_else(|| {
            old.ancestors
                .iter()
                .copied()
                .find(|&(k, a)| self.key(a).is_ok_and(|live| live == k) && self.in_tree(k))
                .map(|(holder, id)| Holder {
                    key: holder,
                    id,
                    // One keeping its children apart (a list, a stack, a
                    // scroll view) places them on its own: the old view
                    // goes on top there.
                    before: (!self.keeps_apart(holder))
                        .then(|| self.under_lifted(holder, key, moving))
                        .flatten(),
                })
        })?;
        let transform = self.parent_transform(host.key)?;
        let start = window_to_parent(transform, old.frame);
        let end = window_to_parent(transform, bounds);
        if !finite(&start) || !finite(&end) {
            return None;
        }
        // On its way, it goes on from where it shows in there: with what
        // moves it that does not move the view holding it.
        let around = self.movers_after(host.key);
        let into = transform.outer_zoom * transform.zoom;
        carry_on(&mut moving.carried, old.id, old, &old.movers, &around, into);
        // Its content, laid out at the size it moves to, moves there from
        // its own layout as it fades.
        let mut morph = Vec::new();
        if let Some(content) = &old.content
            && let Some(frames) = self.content_frames(content, end.size)
        {
            morph.extend(
                content
                    .views
                    .iter()
                    .zip(frames)
                    .filter(|(v, at)| !same_frame(at, &v.frame))
                    .map(|(v, frame)| (v.id, frame)),
            );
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
        // Only what goes with it moves with its layout: a view of it the
        // app placed elsewhere in this commit (in the new view) is where
        // its new parent's layout puts it.
        if !morph.is_empty() {
            fading.sort_unstable();
            morph.retain(|&(v, _)| {
                fading.binary_search(&v).is_ok() || !self.key(v).is_ok_and(|k| self.in_tree(k))
            });
        }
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
                parent: host.id,
                child: old.id,
                before: host.before,
            },
            MountItem::Frame {
                id: old.id,
                frame: start,
            },
        ]);
        // Its content keeps its own layout, clipped to (or scaled with) the
        // bounds it moves through, unless it follows them by its layout.
        if old.resize != SharedResize::Layout {
            self.mount.push(MountItem::FrameContent {
                id: old.id,
                resize: old.resize,
                size: start.size,
            });
        }
        self.mount.extend([
            MountItem::LayoutAnimation(fade),
            MountItem::Frame {
                id: old.id,
                frame: end,
            },
        ]);
        self.mount.extend(
            morph
                .into_iter()
                .map(|(id, frame)| MountItem::Frame { id, frame }),
        );
        self.mount.extend([
            MountItem::Remove { id: old.id },
            MountItem::LayoutAnimation(before),
        ]);
        Some((fading, over.is_some()))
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
    /// the shared element `name` in `scope` laid out outside `screen`, on
    /// the page nearest below it when several carry the key, or none.
    pub(super) fn shared_source(
        &self,
        name: &str,
        scope: Option<&str>,
        screen: Key,
    ) -> Option<NodeId> {
        self.source_among(self.keyed(name), scope, screen)
    }

    /// The views keyed `name`.
    fn keyed<'a>(&'a self, name: &'a str) -> impl Iterator<Item = Key> + 'a {
        self.shared
            .views
            .iter()
            .filter(move |(_, s)| s.key.as_deref() == Some(name))
            .map(|(&k, _)| k)
    }

    /// [`Core::shared_source`] among `keyed`, the views of its key (in any
    /// order: the one chosen does not depend on it).
    fn source_among(
        &self,
        keyed: impl Iterator<Item = Key>,
        scope: Option<&str>,
        screen: Key,
    ) -> Option<NodeId> {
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
        keyed
            .filter(|&k| self.shared_scope(k).map(|s| &**s) == scope)
            .filter_map(|k| {
                // Laid out; visibility and clipping are checked at transition
                // time by the backend so a view scrolled back in before pop
                // still zooms, while one out of sight falls back to center.
                self.window_frame_unclipped(k)?;
                Some((below(k)?, std::cmp::Reverse(k), k))
            })
            .max()
            .map(|(_, _, k)| self.nodes[k as usize].id)
    }

    pub(super) fn dialog_zoom_target(
        &self,
        name: &str,
        scope: Option<&str>,
        dialog: NodeId,
    ) -> Option<NodeId> {
        self.shared.views.iter().find_map(|(&k, shared)| {
            (shared.key.as_deref() == Some(name)
                && self.shared_root(k) == dialog
                && self.shared_scope(k).map(|s| &**s) == scope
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
                // Keep the initial config before insertion, then resolve views
                // again after every Create in this batch.
                self.mount.push(MountItem::ModalConfig { id, config });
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

    /// The view hero `hero` (keyed `name` in `scope`) on hero page `page`
    /// goes back into when the page is popped: the view of its key that
    /// [`Core::shared_source`] finds outside the page, in the hero's layout
    /// root; none with reduced motion. The one rule for the core's own pop
    /// (`shared_leaving`) and for the links a platform pops with
    /// ([`Core::hero_links`]).
    fn hero_return(&self, hero: Key, name: &str, scope: Option<&str>, page: Key) -> Option<NodeId> {
        self.hero_return_among(hero, self.keyed(name), scope, page)
    }

    /// [`Core::hero_return`] among `keyed`, the views of the hero's key.
    fn hero_return_among(
        &self,
        hero: Key,
        keyed: impl Iterator<Item = Key>,
        scope: Option<&str>,
        page: Key,
    ) -> Option<NodeId> {
        if self.class_env.reduce_motion {
            return None;
        }
        let source = self.source_among(keyed, scope, page)?;
        let k = self.key(source).ok()?;
        (self.in_tree(k) && self.shared_root(k) == self.shared_root(hero)).then_some(source)
    }

    /// The page `view` is on (itself, when it is one), or [`NO_KEY`].
    fn page_of(&self, view: Key) -> Key {
        let mut k = view;
        while k != NO_KEY && self.nodes[k as usize].kind != super::Kind::Screen {
            k = self.nodes[k as usize].parent;
        }
        k
    }

    /// The links of hero page `page` ([`crate::ScreenConfig::hero_links`]),
    /// and the keys of its heroes (linked or not), which the page looks
    /// for again when a view of one changes.
    fn hero_links(&self, page: Key) -> (Vec<HeroLink>, Vec<Arc<str>>) {
        // One pass over the keyed views: the page's heroes, and the views
        // of each key, where each hero looks for its source.
        let mut heroes = Vec::new();
        let mut by_name: FxHashMap<&str, Vec<Key>> = FxHashMap::default();
        for (&k, s) in &self.shared.views {
            let Some(name) = s.key.as_deref() else {
                continue;
            };
            by_name.entry(name).or_default().push(k);
            if self.page_of(k) == page {
                heroes.push(k);
            }
        }
        let mut names = Vec::with_capacity(heroes.len());
        let mut links = Vec::new();
        for &k in &heroes {
            let hero = &self.shared.views[&k];
            let Some(name) = hero.key.as_ref() else {
                continue;
            };
            names.push(name.clone());
            let keyed = by_name.get(&**name).into_iter().flatten().copied();
            let scope = self.shared_scope(k).map(|s| &**s);
            let Some(source) = self.hero_return_among(k, keyed, scope, page) else {
                continue;
            };
            let Ok(sk) = self.key(source) else { continue };
            let Some(from) = self.shared.views.get(&sk) else {
                continue;
            };
            links.push((
                k,
                sk,
                HeroLink {
                    hero: self.nodes[k as usize].id,
                    source,
                    bounds: from.bounds,
                    hero_resize: hero.resize,
                    source_resize: from.resize,
                },
            ));
        }
        // A hero inside another linked one, going back into a view inside
        // that one's source, moves with it, in that one's picture; one
        // going elsewhere moves on its own.
        if links.len() > 1 {
            let pairs: Vec<(Key, Key)> = links.iter().map(|&(k, sk, _)| (k, sk)).collect();
            links.retain(|&(k, sk, _)| {
                !pairs.iter().any(|&(outer, outer_source)| {
                    outer != k
                        && outer_source != sk
                        && self.is_within(k, outer)
                        && self.is_within(sk, outer_source)
                })
            });
        }
        // They stack as the core's own pop lifts them: the one ending
        // larger above, equal ones in their sources' tree order, and one
        // inside another above it (it shows in it, and moves on its own out
        // of that one's picture).
        let areas: Vec<f32> = links.iter().map(|&(_, sk, _)| self.end_area(sk)).collect();
        let order = stacking(
            &areas,
            |i, j| self.tree_order(links[i].1, links[j].1),
            |i, j| i != j && self.is_within(links[i].0, links[j].0),
        );
        let links = order.into_iter().map(|i| links[i].2).collect();
        (links, names)
    }

    /// The area of `key`'s frame: moves ending larger stack higher.
    fn end_area(&self, key: Key) -> f32 {
        let f = self.nodes[key as usize].frame.size;
        (f.width.0 * f.height.0).max(0.0)
    }

    /// A view keyed `name` was keyed, re-keyed, let go or changed how it
    /// moves: the hero pages with a hero of that key look for their links
    /// again (a hero new on a page is found when it is placed,
    /// [`Core::hero_pages_changed`]).
    pub(super) fn hero_keys_changed(&mut self, view: Key, name: &str) {
        let on = if view == NO_KEY {
            NO_KEY
        } else {
            self.page_of(view)
        };
        for &page in &self.shared.heroes {
            if self.shared.hero_changed.contains(&page) {
                continue;
            }
            let named = page == on
                || self.nodes[page as usize]
                    .root
                    .as_ref()
                    .is_some_and(|r| r.hero_names.iter().any(|n| &**n == name));
            if named {
                self.shared.hero_changed.push(page);
            }
        }
    }

    /// Every hero page looks for its links again (a scope changed, or
    /// reduced motion).
    pub(super) fn all_hero_links_changed(&mut self) {
        for &page in &self.shared.heroes {
            if !self.shared.hero_changed.contains(&page) {
                self.shared.hero_changed.push(page);
            }
        }
    }

    /// The pages of `stack` changed (`except` leaving it): its hero pages
    /// look for their links again, as the page below one may be another.
    fn stack_changed(&mut self, stack: Key, except: Key) {
        for &page in &self.shared.heroes {
            if page != except
                && self.nodes[page as usize].parent == stack
                && !self.shared.hero_changed.contains(&page)
            {
                self.shared.hero_changed.push(page);
            }
        }
    }

    /// Once the commit's views are placed: the stacks pages were pushed
    /// into in it, and the hero pages views were keyed on in it, look for
    /// their links again.
    fn hero_pages_changed(&mut self, pushed: &[Key]) {
        for &page in pushed {
            if let Some(node) = self.nodes.get(page as usize)
                && node.kind == super::Kind::Screen
                && node.parent != NO_KEY
            {
                let stack = node.parent;
                self.stack_changed(stack, NO_KEY);
            }
        }
        for i in 0..self.shared.entering.len() {
            let (key, id) = self.shared.entering[i];
            if self.key(id) != Ok(key) {
                continue;
            }
            let page = self.page_of(key);
            if page != NO_KEY
                && self.shared.heroes.contains(&page)
                && !self.shared.hero_changed.contains(&page)
            {
                self.shared.hero_changed.push(page);
            }
        }
    }

    /// The stack hero page `page` is in, and whether it showed: whether it
    /// was the page showing in its stack ([`Core::shown_page`], as the stack
    /// was before this commit took pages out of it), and so was each page
    /// holding that stack in its own, up to a dialog or an overlay holding
    /// it ([`Core::page_presenting`]).
    fn page_place(&self, page: Key) -> Option<(Key, bool)> {
        let stack = self.nodes[page as usize].parent;
        if stack == NO_KEY {
            return None;
        }
        let (mut p, mut s) = (page, stack);
        loop {
            // Only a stack shows its pages.
            if self.nodes[s as usize].kind != super::Kind::Stack {
                return Some((stack, false));
            }
            let shown = match self.shared.popped_from.iter().find(|&&(k, _)| k == s) {
                Some(&(_, shown)) => shown,
                None => self.shown_page(s),
            };
            if shown != Some(p) {
                return Some((stack, false));
            }
            p = self.page_presenting(self.nodes[s as usize].parent);
            if p == NO_KEY {
                return Some((stack, true));
            }
            s = self.nodes[p as usize].parent;
            if s == NO_KEY {
                return Some((stack, false));
            }
        }
    }

    /// The page `view` shows with: `NO_KEY` when there is none, or when a
    /// dialog or an overlay (`position: fixed` too) holds `view` in it
    /// first. Those show over every page, so what is in one shows while it
    /// does, even with the page it is in covered.
    fn page_presenting(&self, view: Key) -> Key {
        let mut k = view;
        while k != NO_KEY {
            let n = &self.nodes[k as usize];
            match n.kind {
                super::Kind::Screen => return k,
                super::Kind::Modal => return NO_KEY,
                _ if n.is_overlay() => return NO_KEY,
                _ => k = n.parent,
            }
        }
        NO_KEY
    }

    /// The page showing in `stack` now: the one on top, aside from pages
    /// pushed in this commit and pages the platform popped itself
    /// ([`Core::heroes_returned`]).
    fn shown_page(&self, stack: Key) -> Option<Key> {
        let returned = &self.shared.returned;
        self.nodes[stack as usize]
            .children
            .iter()
            .rev()
            .copied()
            .find(|&c| {
                self.nodes.get(c as usize).is_some_and(|n| {
                    n.parent == stack
                        && !self.shared.pushed.contains(&c)
                        && (returned.is_empty() || !returned.contains(&n.id))
                })
            })
    }

    /// Views were inserted: the hero pages that were out of the window
    /// when they were to look for their links look again (one put back with
    /// a view it is in is no page pushed).
    pub(super) fn hero_pages_inserted(&mut self) {
        for k in std::mem::take(&mut self.shared.hero_detached) {
            if !self.shared.hero_changed.contains(&k) {
                self.shared.hero_changed.push(k);
            }
        }
    }

    /// View `key` is inserted: when it carries a key, the hero pages with
    /// a hero of that key look again (it may be a source anew). A source
    /// put back inside a view taken out with it is left to the platform's
    /// check of the views showing when it pops.
    pub(super) fn hero_source_inserted(&mut self, key: Key) {
        if let Some(name) = self.shared.views.get(&key).and_then(|s| s.key.clone()) {
            self.hero_keys_changed(NO_KEY, &name);
        }
    }

    /// The hero pages whose links may have changed in this commit send
    /// their options again when they did: after layout, with the other
    /// pages' views placed.
    pub(super) fn send_hero_links(&mut self) {
        for k in std::mem::take(&mut self.shared.hero_changed) {
            // Only live pages are heroes: a key of a released one may be
            // free.
            if !self.shared.heroes.contains(&k) {
                continue;
            }
            // One taken out looks once it may be back.
            if !self.in_tree(k) {
                if !self.shared.hero_detached.contains(&k) {
                    self.shared.hero_detached.push(k);
                }
                continue;
            }
            let (links, names) = self.hero_links(k);
            let node = &mut self.nodes[k as usize];
            let created = node.created;
            let Some(root) = node.root.as_mut() else {
                continue;
            };
            root.hero_names = names;
            if root.screen.hero_links == links {
                continue;
            }
            root.screen.hero_links = links;
            if !created {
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
    /// exactly as [`Core::window_frame_with_zoom`] applies them.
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
        self.window_frame_with_zoom(key, false)
            .map(|(frame, _)| frame)
    }

    /// Where `key` lies in the window, with the product of the zoom scales
    /// that applied (those of the scroll views around `key`, `key` itself not
    /// included: its children's coordinates are inside it). `None` when it
    /// does not show: not laid out, a spare list cell, or, with `clip`,
    /// scrolled out of its viewport.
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

/// View `id`, placed where `old` is laid out in a view at zoom `into`,
/// starts where `old` shows: off by what moves it (`movers`), less what moves
/// the view `id` is in just as much (`around`).
fn carry_on(
    out: &mut Vec<MountItem>,
    id: NodeId,
    old: &Leaving,
    movers: &[(NodeId, f32)],
    around: &[(NodeId, f32)],
    into: f32,
) {
    let mut carry = |&(from, zoom): &(NodeId, f32), sign: f32| {
        let rate = sign * zoom / into;
        // Another view's move only takes it along.
        let sized = if from == old.id { rate } else { 0.0 };
        out.push(MountItem::FrameFrom {
            id,
            from,
            by: FrameCarry {
                side: None,
                rates: [rate, rate, sized, sized],
            },
        });
    };
    let only_in = |a: &(NodeId, f32), b: &[(NodeId, f32)]| !b.iter().any(|(id, _)| *id == a.0);
    // Its own move first: its speed is the one kept when several differ.
    for m in movers.iter().filter(|m| only_in(m, around)) {
        carry(m, 1.0);
    }
    for m in around.iter().filter(|m| only_in(m, movers)) {
        carry(m, -1.0);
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
