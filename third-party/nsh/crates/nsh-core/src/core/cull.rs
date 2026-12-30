//! Scroll views make the native views of their content near their
//! viewport only (`EngineConfig::content_culling`). The rows of an
//! `<Each>` far from it wait as placeholders sized like the rows rendered
//! (`Op::Placeholder`): JS renders a row once its placeholder would be
//! made (`JsEvent::Rows`).
//!
//! While the user scrolls, the window reaches further ahead the way the
//! scroll moves, by its last steps (within a bound): the platform moves the
//! content in the frames before what a step makes arrives, so a fast scroll
//! finds its content made rather than empty.
//!
//! A view whose transform moves it culls with its rectangle widened by how
//! far the transform may take it ([`Core::reach_of`]): a static translation
//! or one animated by values the core can bound (`animation/reach.rs`), as
//! a section's entrance slides it a few points. A transform it cannot bound
//! (a scale, a rotation, a gesture's or a scroll view's value) keeps the
//! view and what it holds made with their parent, as does `position:
//! sticky`: its scroll view moves it to its viewport's edge however far its
//! frame is.
//!
//! A text far from the viewport is not typeset: it is estimated, its lines
//! as many as its characters' estimated advances fill, each as high as the
//! engine sets a line of its style (measured once a style on one
//! character). Made as it comes near, it is measured for real, and only
//! when that differs from the estimate for what the layout asked of it is
//! anything laid out again ([`Core::measure_for_real`]): a column of a long
//! document is not laid out again, all its rows, for each row a scroll
//! makes.
//!
//! A long column (a document's blocks, an `<Each>`'s rows, one below the
//! other, none moved by a transform or made on its own) is not walked whole
//! for each scroll: culling notes its children's tops and bottoms and which
//! of them are made, and looks only at those within reach of its viewport
//! and those made ([`Column`]). Each cached column is invalidated locally
//! when that parent's child list or a direct child's culling-relevant state
//! changes, so unrelated ops or relayouts elsewhere in the tree keep the
//! cached column intact.
//!
//! Culled views have frames as made ones do, which `onLayout` and
//! `measure()` read, and keep them as made ones do while nothing in them is
//! laid out anew and they move by whole device pixels
//! ([`Core::cull_frames_in`]): a row that grows at the end of a long
//! document (a reply streamed in) lays the column out again, not the
//! frames of every row before it.

use taffy::Position;

use super::{Core, FrameGeometry, Key, Kind, NO_KEY, Origin, centers_content, scroll_extent};
use crate::{geometry::Bounds, mount::MountItem, ops::EventKind, text::TextEngine};

/// How far around its viewport a scroll view mounts its content, in
/// viewports on each side (as lists' overscan).
const OVERSCAN: f32 = 1.0;

/// How far from its viewport a scroll view lets made views go again, in
/// viewports on each side: further than [`OVERSCAN`], so a view scrolled
/// a little out and back stays.
const RECLAIM: f32 = 3.0;

/// How many of its last steps a scrolling view's culling window reaches
/// ahead, the way it moves: what a step makes shows a frame or two later
/// (the engine's commit, the platform's next frame), when the platform
/// has moved on as far again.
pub(super) const LEAD_STEPS: f32 = 3.0;

/// How many steps ahead what is made counts as in sight, made at once
/// rather than within the turn's budget (`pace.rs`): where the next frame
/// shows. What lies further comes nearest first, as the budget allows.
pub(super) const SIGHT_STEPS: f32 = 1.0;

/// The furthest a scrolling view reaches ahead, in viewports; a longer
/// step is a jump (a scroll bar dragged across), which reaches no further.
const LEAD_MAX: f32 = 8.0;

/// The fewest children a parent has for culling to note it as a
/// [`Column`]: fewer are walked as quickly.
const COLUMN_MIN: usize = 64;

/// A parent's children as culling found them, invalidated locally on
/// structural or direct-child changes.
pub(super) enum Column {
    /// Not one below/beside the other, or one of them shows or is made on its
    /// own: walked whole.
    Walked,
    /// Monotonically ordered along one axis (`horizontal == false`: y tops/bottoms,
    /// `horizontal == true`: x lefts/rights). `made` spans every created child
    /// (for `created_end` and resetting on epoch/holder changes); `active_made`
    /// spans only created children not yet settled off-screen.
    Stacked {
        horizontal: bool,
        starts: Vec<f32>,
        ends: Vec<f32>,
        made: (usize, usize),
        active_made: (usize, usize),
    },
}

/// Which child index ranges of a parent [`Core::sync_culled_in`] should visit.
enum ColumnWalk {
    /// Non-monotonic or small parent: walk `0..children.len()`.
    Full,
    /// Monotonic [`Column::Stacked`]: up to three disjoint ascending ranges
    /// covering `active_made \ (first..last)` and `first..last`.
    Ranges {
        first: usize,
        last: usize,
        ranges: [(usize, usize); 3],
        count: usize,
    },
}

/// Recorded ranges walked for a [`Column::Stacked`] parent so its `made` and
/// `active_made` spans can be updated after `cull_settled` is finalized.
struct WalkedColumn {
    parent: Key,
    first: usize,
    last: usize,
    ranges: [(usize, usize); 3],
    count: usize,
}

/// The most views a subtree given up may have: a larger one is kept, so
/// the check stays cheap on every scroll.
const RECLAIM_MAX_NODES: usize = 200;

/// How high a placeholder is until rows rendered beside it give its size.
const PLACEHOLDER_HEIGHT: f32 = 44.0;

/// How a parent lays out the rows rendered beside its placeholders
/// ([`Core::size_placeholders`]).
#[derive(Clone, Copy)]
enum Rendered {
    /// In its flow, this wide and high on average.
    Flow(f32, f32),
    /// All placed absolutely.
    Placed,
}

impl<M: TextEngine> Core<M> {
    /// Invalidates the cached [`Column`] for `parent`, if any.
    #[inline]
    pub(super) fn invalidate_column(&mut self, parent: Key) {
        if !self.columns.is_empty() {
            self.columns.remove(&parent);
        }
    }

    /// Invalidates the cached [`Column`] for `key`'s parent, if any.
    #[inline]
    pub(super) fn invalidate_parent_column(&mut self, key: Key) {
        if !self.columns.is_empty() {
            let parent = self.nodes[key as usize].parent;
            if parent != NO_KEY {
                self.columns.remove(&parent);
            }
        }
    }

    /// The scroll view that culls the children of `parent` (`parent`
    /// itself, or the nearest scroll view around it), when there is one.
    pub(super) fn cull_scope(&self, parent: Key) -> Option<Key> {
        // A terminal's views are its Cells, as cheap as the core's nodes,
        // and its search and focus keys read all of them.
        if self.layout.grid().is_some() || !self.culls_content {
            return None;
        }
        let mut key = parent;
        while key != NO_KEY {
            let node = &self.nodes[key as usize];
            if node.list.is_some() || node.kind == Kind::Cell || node.is_layout_root() {
                return None;
            }
            // A view inside a text (an attachment) is laid out on its own
            // and placed by its text, which makes it with its view:
            // culling's walk never reaches into it, so what it holds
            // would wait for good.
            if node.inline && node.kind != Kind::Text && node.layout.is_some() {
                return None;
            }
            if node.kind == Kind::Scroll {
                return node
                    .scroll
                    .as_ref()
                    .is_some_and(|s| !s.behavior.zooms())
                    .then_some(key);
            }
            // Content that moves as a whole by more than can be told: where
            // its children show is not near their frames. A translation of
            // known reach widens their rectangles instead (`sync_culled_in`).
            self.reach_of(key)?;
            key = node.parent;
        }
        None
    }

    /// Whether `key` is made with its parent wherever it is: it may show
    /// away from its frame, or lays out on its own (a dialog's modal, which
    /// [`Core::sync_culled`] never comes back to).
    pub(super) fn never_culled(&self, key: Key) -> bool {
        let node = &self.nodes[key as usize];
        node.rare().follow.is_some()
            || node.decoration
            || node.is_overlay()
            || node.is_layout_root()
            || self.reach_of(key).is_none()
    }

    /// How far `key`'s transform may move it from its frame, in points
    /// along x and along y (either way): `(0, 0)` without one; `None` when
    /// that cannot be told, for a scale, a rotation, a skew or a
    /// perspective, or a translation by a value without a bound (a
    /// gesture's, a scroll view's: `animation/reach.rs`), and for a sticky
    /// view, which its scroll view pins. Animated opacity and colors move
    /// nothing.
    pub(super) fn reach_of(&self, key: Key) -> Option<(f32, f32)> {
        use crate::{animation::AnimationProp, transform::TransformKind};
        let node = &self.nodes[key as usize];
        if node.rare().sticky.is_some() {
            return None;
        }
        let ops = node.view_style.transform.ops();
        if ops.is_empty() {
            return Some((0.0, 0.0));
        }
        let (mut x, mut y) = (0.0f32, 0.0f32);
        for (i, op) in ops.iter().enumerate() {
            let animated = node
                .rare()
                .animated
                .iter()
                .find(|(prop, _)| *prop == AnimationProp::Transform(i as u8))
                .map(|&(_, value)| value);
            let (lo, hi) = match animated {
                Some(value) => self.reach.range(value)?,
                None => (op.value, op.value),
            };
            let far = lo.abs().max(hi.abs());
            let size = node.frame.size;
            match op.kind {
                TransformKind::TranslateX => x += far,
                TransformKind::TranslateY => y += far,
                TransformKind::TranslateXFraction if size.width.0.is_finite() => {
                    x += far * size.width.0
                }
                TransformKind::TranslateYFraction if size.height.0.is_finite() => {
                    y += far * size.height.0
                }
                // An entry that changes nothing (a scale of 1).
                kind if animated.is_none() && op.value == kind.identity() => {}
                _ => return None,
            }
        }
        (x.is_finite() && y.is_finite()).then_some((x, y))
    }

    /// Holds back `child`, about to be made in `scope`'s content, when it
    /// may be culled; whether it was.
    pub(super) fn hold_back(&mut self, scope: Option<Key>, child: Key) -> bool {
        if self.nodes[child as usize].placeholder && (scope.is_none() || self.never_culled(child)) {
            // Nothing culls it: its row is rendered in its place now.
            self.ask_row(child);
            return true;
        }
        let Some(scope) = scope else {
            return self.pace_hold(child);
        };
        if self.nodes[child as usize].created || self.never_culled(child) {
            return false;
        }
        self.nodes[child as usize].culled = true;
        if let Some(scroll) = self.nodes[scope as usize].scroll.as_mut()
            && !scroll.culls
        {
            scroll.culls = true;
            self.culling.push(scope);
        }
        self.cull_dirty = true;
        true
    }

    /// The frame of culled `key` and its subtree's, as
    /// [`Core::emit_frames_in`] gives made views theirs, with no mount
    /// items: what `onLayout`, `measure()` and [`Core::sync_culled`] read.
    ///
    /// A subtree whose frames stand ([`Core::frames_stand`]) is not walked
    /// again: a row that grows at the end of a long document (a reply
    /// streamed in) lays its column out again each time, and the culled
    /// rows before it keep their frames.
    pub(super) fn cull_frames_in(&mut self, key: Key, hidden: bool, origin: Origin) {
        let node = &mut self.nodes[key as usize];
        node.culled = true;
        let Some(layout) = node.layout else { return };
        let hidden = hidden || self.layout.displays_none(layout);
        let ratio = self.frame_ratio();
        if !hidden && self.frames_stand(key, layout, origin, ratio) {
            self.nodes[key as usize].emitted = Some((origin, ratio));
            return;
        }
        self.framing_culled();
        let unrounded = *self.layout.unrounded_layout(layout);
        // Placed as `emit_frames_in` places it: in a containing block
        // further up, mirrored in a right-to-left horizontal scroll view.
        let FrameGeometry {
            escaping,
            containing,
            rounded: l,
            frame,
            selection_margins,
        } = self.frame_geometry(key, layout, &unrounded, origin, ratio, true);
        let frame = if hidden {
            // As `Core::emit_frames_in` does for a made cell: a cell waiting
            // to be made (`pace.rs`) gets its views' frames back when its
            // list places it.
            if self.nodes[key as usize].kind == Kind::Cell {
                self.nodes[key as usize].relaid = true;
            }
            Bounds::default()
        } else {
            // A scroll view's content size, sent with the frame when it is
            // made (a list's view in its parent's viewport has none).
            let node = &mut self.nodes[key as usize];
            if node.kind == Kind::Scroll
                && let Some(scroll) = node.scroll.as_mut()
            {
                scroll.culled_content = Some(scroll_extent(
                    &l,
                    scroll.horizontal,
                    centers_content(&scroll.behavior),
                ));
            }
            frame
        };
        let selection_margins = if hidden {
            (crate::Points::ZERO, crate::Points::ZERO)
        } else {
            selection_margins
        };
        let node = &mut self.nodes[key as usize];
        if node.kind == Kind::Text && node.rare().selection_margins != selection_margins {
            node.rare_mut().selection_margins = selection_margins;
        }
        if node.frame != frame {
            let (resized, has_fractions, parent, id, has_layout_event) = (
                node.frame.size != frame.size,
                node.view_style.transform.has_fractions(),
                node.parent,
                node.id,
                node.events.contains(EventKind::Layout),
            );
            node.frame = frame;
            self.cull_epoch += 1;
            if parent != NO_KEY {
                self.invalidate_column(parent);
            }
            if has_layout_event {
                self.events.push(crate::element::JsEvent::Event(
                    id,
                    EventKind::Layout,
                    crate::ops::EventPayload::Layout(frame),
                ));
            }
            if has_fractions && resized {
                self.sync_reclaim_self(key);
            }
        }
        self.layout.emitted(layout);
        let mut escapes = escaping;
        let node = &self.nodes[key as usize];
        if node.kind.is_container() && node.kind != Kind::List {
            let inner = Origin::of(
                taffy::Point {
                    x: containing.at.x + unrounded.location.x,
                    y: containing.at.y + unrounded.location.y,
                },
                unrounded.size,
                ratio,
            );
            let children = std::mem::take(&mut self.nodes[key as usize].children);
            for &child in &children {
                let c = &self.nodes[child as usize];
                if !c.is_layout_root() && !c.created {
                    self.cull_frames_in(child, hidden, inner);
                    escapes |= self.nodes[child as usize].escapes;
                }
            }
            self.nodes[key as usize].children = children;
        }
        let node = &mut self.nodes[key as usize];
        node.escapes = escapes;
        // Laid out again when it is shown, and when it is made
        // (`Core::mount_state`).
        node.emitted = (!hidden).then_some((origin, ratio));
    }

    /// Scroll view `key` scrolled or was laid out again: what it culls is
    /// looked at again in this commit.
    pub(super) fn cull_moved(&mut self, key: Key) {
        if self.nodes[key as usize]
            .scroll
            .as_ref()
            .is_some_and(|s| s.culls)
        {
            self.cull_dirty = true;
        }
    }

    /// Whether scroll views mount their content as it comes near
    /// (`cull.rs`, the default), or all of it as it is made: what a test
    /// driver reads (`nsh test`'s steps reach every view of a page, as
    /// they always did). Turned off, what is culled is made in the next
    /// commit.
    pub fn set_content_culling(&mut self, enabled: bool) {
        if self.culls_content == enabled {
            return;
        }
        self.culls_content = enabled;
        self.columns.clear();
        // Off: what is culled is made. On again: what went far away while
        // it was off is given up (the scroll views stay in `culling`).
        if !self.culling.is_empty() {
            self.cull_dirty = true;
        }
    }

    /// Makes the culled views that came within the window of the scroll
    /// views around them; whether it made any (their styles, texts and
    /// images then go out in another round of the commit).
    pub(super) fn sync_culled(&mut self) -> bool {
        self.cull_dirty = false;
        let mut made = false;
        let mut i = 0;
        while i < self.culling.len() {
            let scope = self.culling[i];
            let (made_here, left) = self.sync_culled_in(scope);
            made |= made_here;
            if left {
                i += 1;
            } else {
                // Gone, or everything in it made with culling off.
                if let Some(scroll) = self
                    .nodes
                    .get_mut(scope as usize)
                    .and_then(|n| n.scroll.as_mut())
                {
                    scroll.culls = false;
                }
                self.culling.swap_remove(i);
            }
        }
        made
    }

    /// [`Core::sync_culled`] in scroll view `scope`: whether it made views,
    /// and whether it is still to be looked at (some of its content is
    /// culled, or may be given up as it scrolls).
    fn sync_culled_in(&mut self, scope: Key) -> (bool, bool) {
        let Some(node) = self.nodes.get(scope as usize) else {
            return (false, false);
        };
        let Some(scroll) = node.scroll.as_deref() else {
            return (false, false);
        };
        // Gone (its slot may hold another node now).
        if node.kind != Kind::Scroll || !scroll.culls {
            return (false, false);
        }
        // Not made or not placed yet: looked at once it is.
        if !node.created || node.frame.origin.x.0.is_nan() || !self.in_tree(scope) {
            return (false, true);
        }
        let (w, h) = (node.frame.size.width.0, node.frame.size.height.0);
        // In a subtree hidden with `display: none` (itself or a view around
        // it), it shows none of its content: the subtree is laid out at zero
        // frames, and its culled views would all count as empty, so as
        // showing, and be made at once (thousands of them in a long list,
        // given up again once it shows). What it culls waits, as it does
        // far away; shown again, a relayout looks again.
        if self.displays_none(scope) {
            return (false, true);
        }
        let (x, y) = scroll.edge_offset();
        let scroll_horizontal = scroll.horizontal;
        // Each reaches ahead of a scroll as far as its next frames take it.
        let ahead = scroll.lead(w, h, LEAD_STEPS);
        let window = ahead.widen((
            x - w * OVERSCAN,
            y - h * OVERSCAN,
            x + w * (1.0 + OVERSCAN),
            y + h * (1.0 + OVERSCAN),
        ));
        let far = ahead.widen((
            x - w * RECLAIM,
            y - h * RECLAIM,
            x + w * (1.0 + RECLAIM),
            y + h * (1.0 + RECLAIM),
        ));
        let sight = scroll.lead(w, h, SIGHT_STEPS).widen((x, y, x + w, y + h));
        let holders = self.view_holders();
        if self.cull_settled_epoch != self.cull_epoch
            || self.cull_settled_reclaim_epoch != self.reclaim_epoch
            || self.cull_settled_holders != holders
        {
            self.cull_settled.clear();
            self.cull_settled_epoch = self.cull_epoch;
            self.cull_settled_reclaim_epoch = self.reclaim_epoch;
            self.cull_settled_holders.clear();
            self.cull_settled_holders.extend_from_slice(&holders);
            for column in self.columns.values_mut() {
                if let Column::Stacked {
                    made, active_made, ..
                } = column
                {
                    *active_made = *made;
                }
            }
        }
        let holder_ancestors = self.holder_ancestors(&holders);
        let mut made = false;
        let mut stack = std::mem::take(&mut self.cull_scratch);
        stack.clear();
        stack.push((scope, 0.0f32, 0.0f32, 0.0f32, 0.0f32, None));
        let mut settle_candidates: rustc_hash::FxHashMap<Key, bool> = Default::default();
        let mut walked_columns: Vec<WalkedColumn> = Vec::new();
        // `ex`, `ey`: how far the transforms between the scroll view and
        // `parent` may move what it holds; each child's rectangle is
        // widened by them and its own (`Core::reach_of`).
        self.cull_walking = true;
        while let Some((parent, px, py, ex, ey, settle_owner)) = stack.pop() {
            // In a long column/row, walk only the disjoint ranges of active
            // made children outside `far` and children within reach of `far`.
            let walk = self.column_walk(parent, (px, py), (ex, ey), far, scroll_horizontal);
            if matches!(walk, ColumnWalk::Ranges { .. })
                && let Some(Column::Stacked { made, .. }) = self.columns.get(&parent)
            {
                let p = &mut self.nodes[parent as usize];
                p.created_end = p.created_end.min(made.1 as u32);
            }
            let (full_walk, ranges, range_count) = match walk {
                ColumnWalk::Full => (
                    true,
                    [
                        (0, self.nodes[parent as usize].children.len()),
                        (0, 0),
                        (0, 0),
                    ],
                    1,
                ),
                ColumnWalk::Ranges {
                    first,
                    last,
                    ranges,
                    count,
                } => {
                    walked_columns.push(WalkedColumn {
                        parent,
                        first,
                        last,
                        ranges,
                        count,
                    });
                    (false, ranges, count)
                }
            };
            let mut last_created_rank0 = 0u32;
            for &(start, end) in &ranges[..range_count] {
                let mut next_anchor: Option<Option<usize>> = None;
                let mut i = start;
                while let Some(&child) = self.nodes[parent as usize].children.get(i) {
                    if i >= end {
                        break;
                    }
                    let pos = i;
                    i += 1;
                    self.scrolling();
                    let c = &self.nodes[child as usize];
                    if c.layout.is_none() || c.is_layout_root() {
                        if full_walk && c.created && c.stack_rank() == (0, false) {
                            last_created_rank0 = pos as u32 + 1;
                        }
                        continue;
                    }
                    let f = c.frame;
                    let (cx, cy) = (px + f.origin.x.0, py + f.origin.y.0);
                    let (cw, ch) = (f.size.width.0, f.size.height.0);
                    // Where its transforms may take it: without a bound, it
                    // shows wherever it is.
                    let (ox, oy) = self
                        .reach_of(child)
                        .unwrap_or((f32::INFINITY, f32::INFINITY));
                    let (rx, ry) = (ex + ox, ey + oy);
                    // Its rectangle widened by them (left, top, right, bottom).
                    let r = (cx - rx, cy - ry, cx + cw + rx, cy + ch + ry);
                    let meets =
                        |w: (f32, f32, f32, f32)| r.0 < w.2 && r.1 < w.3 && r.2 > w.0 && r.3 > w.1;
                    let c = &self.nodes[child as usize];
                    if let Some(owner) = settle_owner
                        && (ox != 0.0 || oy != 0.0 || c.escapes)
                    {
                        settle_candidates.insert(owner, false);
                    }
                    if c.created {
                        // Far away, holding nothing a view keeps: given up.
                        let away = cw > 0.0 && ch > 0.0 && !meets(far);
                        if !away && !self.cull_settled.is_empty() {
                            self.cull_settled.remove(&child);
                        }
                        if away && self.culls_content {
                            if self.reclaimable_fast(child, &holder_ancestors, &holders) {
                                self.reclaim(child);
                                continue;
                            }
                            if self.cull_settled.contains(&child) {
                                let c = &self.nodes[child as usize];
                                if full_walk && c.stack_rank() == (0, false) {
                                    last_created_rank0 = pos as u32 + 1;
                                }
                                continue;
                            }
                        }
                        let c = &self.nodes[child as usize];
                        if full_walk && c.stack_rank() == (0, false) {
                            last_created_rank0 = pos as u32 + 1;
                        }
                        if c.kind.is_container() && c.kind != Kind::Scroll && c.list.is_none() {
                            let child_owner = if settle_owner.is_some() {
                                settle_owner
                            } else if away
                                && self.culls_content
                                && !c.escapes
                                && ox == 0.0
                                && oy == 0.0
                            {
                                settle_candidates.insert(child, true);
                                Some(child)
                            } else {
                                None
                            };
                            stack.push((child, cx, cy, rx, ry, child_owner));
                        }
                        continue;
                    }
                    if !c.culled {
                        continue;
                    }
                    if let Some(owner) = settle_owner
                        && (c.placeholder
                            || f.origin.x.0.is_nan()
                            || cw <= 0.0
                            || ch <= 0.0
                            || self.never_culled(child))
                    {
                        settle_candidates.insert(owner, false);
                    }
                    // Not placed yet (NaN), empty (what it holds may overflow
                    // it), or within the window.
                    let near = meets(window);
                    let shows = !self.culls_content
                        || f.origin.x.0.is_nan()
                        || cw <= 0.0
                        || ch <= 0.0
                        || near
                        || self.never_culled(child);
                    if !shows {
                        continue;
                    }
                    if self.nodes[child as usize].placeholder {
                        if let Some(owner) = settle_owner {
                            settle_candidates.insert(owner, false);
                        }
                        self.ask_row(child);
                        continue;
                    }
                    // In the overscan, not in sight (nor where the scroll goes
                    // next): within the turn's budget (`pace.rs`).
                    let seen = meets(sight);
                    if self.culls_content
                        && !seen
                        && !f.origin.x.0.is_nan()
                        && cw > 0.0
                        && ch > 0.0
                        && !self.never_culled(child)
                        && !self.pace_overscan()
                    {
                        if let Some(owner) = settle_owner {
                            settle_candidates.insert(owner, false);
                        }
                        continue;
                    }
                    if let Some(owner) = settle_owner {
                        settle_candidates.insert(owner, false);
                    }
                    self.make_culled_at(parent, child, pos, Some(&mut next_anchor));
                    made = true;
                    let c = &self.nodes[child as usize];
                    if full_walk && c.created && c.stack_rank() == (0, false) {
                        last_created_rank0 = pos as u32 + 1;
                    }
                    if c.kind.is_container() {
                        stack.push((child, cx, cy, rx, ry, None));
                    }
                }
            }
            if full_walk {
                self.nodes[parent as usize].created_end = last_created_rank0;
            }
        }
        for (candidate, ok) in settle_candidates {
            if ok
                && self
                    .nodes
                    .get(candidate as usize)
                    .is_some_and(|n| n.created)
            {
                self.cull_settled.insert(candidate);
            }
        }
        for walked in walked_columns {
            self.note_column_made(
                walked.parent,
                walked.first,
                walked.last,
                &walked.ranges[..walked.count],
            );
        }
        self.cull_walking = false;
        self.cull_scratch = stack;
        // Still to be looked at as it scrolls, though all its content is
        // made: what is far away is given up (with culling off too, so that
        // turned on again it gives up what went far away meanwhile).
        (made, true)
    }

    /// Which children of `parent` culling looks at: in a long [`Column`], up to
    /// three disjoint ascending ranges covering `active_made \ (first..last)`
    /// and `first..last` (children within reach of `far`); otherwise all of them.
    fn column_walk(
        &mut self,
        parent: Key,
        origin: (f32, f32),
        ext: (f32, f32),
        far: (f32, f32, f32, f32),
        scroll_horizontal: bool,
    ) -> ColumnWalk {
        if !self.culls_content || self.nodes[parent as usize].children.len() < COLUMN_MIN {
            return ColumnWalk::Full;
        }
        if !self.columns.contains_key(&parent) {
            let column = self.find_column(parent, scroll_horizontal);
            self.columns.insert(parent, column);
        } else {
            #[cfg(all(test, debug_assertions))]
            self.debug_verify_column(parent, scroll_horizontal);
        }
        let Some(Column::Stacked {
            horizontal,
            starts,
            ends,
            active_made,
            ..
        }) = self.columns.get(&parent)
        else {
            return ColumnWalk::Full;
        };
        let (origin, ext, far_start, far_end) = if *horizontal {
            (origin.0, ext.0, far.0, far.2)
        } else {
            (origin.1, ext.1, far.1, far.3)
        };
        // Meeting `far` along the stacking axis: its start before `far`'s end,
        // its end past `far`'s start, both in order.
        let first = ends.partition_point(|&e| origin + e + ext <= far_start);
        let last = starts.partition_point(|&s| origin + s - ext < far_end);
        let first = first.min(last);
        let mut ranges = [(0usize, 0usize); 3];
        let mut count = 0usize;
        if active_made.0 < active_made.1 && active_made.0 < first {
            ranges[count] = (active_made.0, active_made.1.min(first));
            count += 1;
        }
        if first < last {
            ranges[count] = (first, last);
            count += 1;
        }
        if active_made.0 < active_made.1 && active_made.1 > last {
            ranges[count] = (active_made.0.max(last), active_made.1);
            count += 1;
        }
        ColumnWalk::Ranges {
            first,
            last,
            ranges,
            count,
        }
    }

    /// Whether `parent`'s children form a monotonic [`Column`] along
    /// `scroll_horizontal` (or the perpendicular axis if not).
    fn find_column(&self, parent: Key, scroll_horizontal: bool) -> Column {
        if let Some(col) = self.find_column_axis(parent, scroll_horizontal) {
            return col;
        }
        if let Some(col) = self.find_column_axis(parent, !scroll_horizontal) {
            return col;
        }
        Column::Walked
    }

    /// Checks whether `parent`'s children are monotonically ordered along
    /// `horizontal` (`false`: top-to-bottom y, `true`: left-to-right x).
    fn find_column_axis(&self, parent: Key, horizontal: bool) -> Option<Column> {
        let children = &self.nodes[parent as usize].children;
        let mut starts = Vec::with_capacity(children.len());
        let mut ends = Vec::with_capacity(children.len());
        let mut made = (usize::MAX, 0);
        let (mut prev_start, mut prev_end) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        for (i, &child) in children.iter().enumerate() {
            let c = &self.nodes[child as usize];
            let f = c.frame;
            let (s, len) = if horizontal {
                (f.origin.x.0, f.size.width.0)
            } else {
                (f.origin.y.0, f.size.height.0)
            };
            let plain = c.layout.is_some()
                && !c.is_layout_root()
                && !c.is_overlay()
                && c.rare().follow.is_none()
                && !c.decoration
                && c.rare().sticky.is_none()
                && c.view_style.transform.ops().is_empty()
                && f.origin.x.0.is_finite()
                && f.origin.y.0.is_finite()
                && f.size.height.0 > 0.0
                && f.size.width.0 > 0.0;
            if !plain || s < prev_start || s + len < prev_end {
                return None;
            }
            (prev_start, prev_end) = (s, s + len);
            starts.push(s);
            ends.push(s + len);
            if c.created {
                made = (made.0.min(i), i + 1);
            }
        }
        Some(Column::Stacked {
            horizontal,
            starts,
            ends,
            made,
            active_made: made,
        })
    }

    /// Verifies in debug tests that the cached [`Column`] for `parent` matches
    /// a fresh scan of `parent`'s children.
    #[cfg(all(test, debug_assertions))]
    fn debug_verify_column(&self, parent: Key, scroll_horizontal: bool) {
        let cached = self.columns.get(&parent).expect("column just populated");
        let fresh = self.find_column(parent, scroll_horizontal);
        match (cached, &fresh) {
            (Column::Walked, Column::Walked) => {}
            (
                Column::Stacked {
                    horizontal: ch,
                    starts: cs,
                    ends: ce,
                    made: cm,
                    active_made: cam,
                },
                Column::Stacked {
                    horizontal: fh,
                    starts: fs,
                    ends: fe,
                    made: fm,
                    ..
                },
            ) => {
                debug_assert_eq!(ch, fh, "cached column axis diverged for parent {parent}");
                debug_assert_eq!(cs, fs, "cached column starts diverged for parent {parent}");
                debug_assert_eq!(ce, fe, "cached column ends diverged for parent {parent}");
                if fm.0 < fm.1 {
                    debug_assert!(
                        cm.0 <= fm.0 && cm.1 >= fm.1,
                        "cached column made {cm:?} missed created span {fm:?} for parent {parent}"
                    );
                }
                let children = &self.nodes[parent as usize].children;
                for (i, &child) in children.iter().enumerate() {
                    if self.nodes[child as usize].created && !self.cull_settled.contains(&child) {
                        debug_assert!(
                            cam.0 <= i && i < cam.1,
                            "cached column active_made {cam:?} missed active created child {i} for parent {parent}"
                        );
                    }
                }
            }
            _ => panic!("cached column variant diverged for parent {parent}"),
        }
    }

    /// Updates `made` and `active_made` for a [`Column::Stacked`] parent after
    /// its walked ranges and settle pass finish.
    fn note_column_made(
        &mut self,
        parent: Key,
        first: usize,
        last: usize,
        ranges: &[(usize, usize)],
    ) {
        if !matches!(self.columns.get(&parent), Some(Column::Stacked { .. })) {
            return;
        }
        let children = &self.nodes[parent as usize].children;
        let mut range_made = (usize::MAX, 0);
        let mut range_active = (usize::MAX, 0);
        for &(start, end) in ranges {
            for (i, &child) in children.iter().enumerate().take(end).skip(start) {
                if self.nodes[child as usize].created {
                    range_made = (range_made.0.min(i), range_made.1.max(i + 1));
                    if (i >= first && i < last) || !self.cull_settled.contains(&child) {
                        range_active = (range_active.0.min(i), range_active.1.max(i + 1));
                    }
                }
            }
        }
        let has_settled = !self.cull_settled.is_empty();
        if let Some(Column::Stacked {
            made, active_made, ..
        }) = self.columns.get_mut(&parent)
        {
            *active_made = range_active;
            if !has_settled {
                *made = range_made;
            } else if range_made.0 < range_made.1 {
                *made = (made.0.min(range_made.0), made.1.max(range_made.1));
            }
        }
    }

    /// Makes culled `child`'s native view in made `parent`'s, at its place
    /// among its siblings, with the frame the core has for it.
    pub(super) fn make_culled(&mut self, parent: Key, child: Key) {
        self.flush_detached_node(parent);
        let Some((pos, looked)) =
            super::position_from_ends(&self.nodes[parent as usize].children, &child)
        else {
            self.ensure_created(child);
            self.mount.push(MountItem::Insert {
                parent: self.nodes[parent as usize].id,
                child: self.nodes[child as usize].id,
                before: None,
            });
            self.cull_made = true;
            return;
        };
        self.placing(looked);
        self.make_culled_at(parent, child, pos, None);
    }

    /// [`Self::make_culled`] when `child`'s index `pos` in `parent`'s children
    /// is already known, avoiding a sibling search and optionally reusing a
    /// forward anchor cursor across a walk.
    pub(super) fn make_culled_at(
        &mut self,
        parent: Key,
        child: Key,
        pos: usize,
        next_anchor: Option<&mut Option<Option<usize>>>,
    ) {
        self.ensure_created(child);
        self.note_created_child(parent, child, pos);
        let before = self.native_before_at_hint(parent, child, pos, next_anchor);
        self.mount.push(MountItem::Insert {
            parent: self.nodes[parent as usize].id,
            child: self.nodes[child as usize].id,
            before,
        });
        self.cull_made = true;
    }

    /// Makes culled `key` and the culled views around it (a command for it
    /// needs its native view); whether it is made now.
    pub(super) fn uncull(&mut self, key: Key) -> bool {
        let mut chain = Vec::new();
        let mut k = key;
        while k != NO_KEY && !self.nodes[k as usize].created {
            if !self.nodes[k as usize].culled {
                return false;
            }
            chain.push(k);
            k = self.nodes[k as usize].parent;
        }
        if k == NO_KEY {
            return false;
        }
        for &node in chain.iter().rev() {
            let parent = self.nodes[node as usize].parent;
            self.make_culled(parent, node);
        }
        self.nodes[key as usize].created
    }

    /// Makes any culled descendants of made `root` that no longer sit under
    /// an outer scroll view's culling scope (for example, a view promoted to
    /// `position: fixed`, which becomes a layout root that the outer scroll
    /// view's `sync_culled_in` skips). Stops at nested scroll views, lists,
    /// overlays, and layout roots, which manage their own subtrees.
    pub(super) fn uncull_subtree(&mut self, root: Key) {
        let node = &self.nodes[root as usize];
        if !node.created
            || !node.kind.is_container()
            || node.kind == Kind::Scroll
            || node.list.is_some()
        {
            return;
        }
        let mut stack = vec![root];
        while let Some(parent) = stack.pop() {
            // Its children as they are: not those a deferred detach still
            // lists (released ones among them).
            self.flush_detached_node(parent);
            let mut next_anchor: Option<Option<usize>> = None;
            let mut i = 0;
            while let Some(&child) = self.nodes[parent as usize].children.get(i) {
                let pos = i;
                i += 1;
                let c = &self.nodes[child as usize];
                if c.layout.is_none() || c.is_layout_root() || c.is_overlay() {
                    continue;
                }
                if c.created {
                    if c.kind.is_container() && c.kind != Kind::Scroll && c.list.is_none() {
                        stack.push(child);
                    }
                    continue;
                }
                if c.culled {
                    if c.placeholder {
                        self.ask_row(child);
                    } else {
                        self.make_culled_at(parent, child, pos, Some(&mut next_anchor));
                    }
                }
            }
        }
    }

    /// Text block `key` gets its view: what it was laid out with while
    /// culled, an estimate, gives way to its measured size in the next
    /// layout, which keeps what the scroll views show where it is
    /// (`resize_anchor.rs`), as text that waited through a resize does.
    pub(super) fn measure_for_real(&mut self, key: Key) {
        let Some(layout) = self.nodes[key as usize].layout else {
            return;
        };
        let Some(super::LeafContext::Text(cx)) = self.layout.get_node_context_mut(layout) else {
            return;
        };
        cx.deferred = false;
        let estimated_at = std::mem::take(&mut cx.estimated_at);
        if estimated_at == 0 {
            return;
        }
        cx.cache = None;
        cx.baseline = None;
        cx.min_content = None;
        // Measured as estimated for every input the layout asked of it, it
        // leaves every layout standing: a column of many rows is not laid
        // out again for each row a scroll makes. Attachments are placed by
        // a final layout, laid out again with the rest.
        let attachments =
            !cx.alignments.is_empty() || !self.nodes[key as usize].rare().attached.is_empty();
        let commit_seq = self.measure_cache.commit_seq;
        let measure = super::leaf_measure(&self.text_engine, &mut self.measure_cache);
        if attachments || !self.layout.measures_as_before(layout, measure) {
            self.layout.mark_dirty(layout);
            self.needs_layout = true;
            // Only an estimate committed in an earlier batch was shown on
            // screen; a brand-new text held back and realized in the same
            // commit must not anchor against Round 1's transient estimate.
            if estimated_at < commit_seq {
                self.resize_settling = true;
            }
        }
    }

    /// The nodes whose views must outlive scrolling away: the focus, the
    /// hosts of open overlays and the ends of a text selection.
    fn view_holders(&self) -> Vec<Key> {
        let mut holders: Vec<Key> = self
            .selection_kept
            .iter()
            .filter_map(|&id| self.key(id).ok())
            .collect();
        if let Some((key, _)) = self.focus {
            holders.push(key);
        }
        // A reveal is resolved after layout; its target must survive the
        // culling pass until that command has its text attachment's position.
        holders.extend(self.commands.iter().filter_map(|(id, command)| {
            matches!(command, crate::Command::Reveal(_))
                .then(|| self.key(*id).ok())
                .flatten()
        }));
        // A shown overlay is in `shown_overlays`: not every hint of a document.
        holders.extend(
            self.overlay_state
                .shown_overlays
                .iter()
                .filter_map(|&o| self.overlay(o).and_then(|o| o.host))
                .filter_map(|id| self.key(id).ok()),
        );
        holders
    }

    /// Whether `key` is an uncreated overlay whose subtree is skipped by
    /// reclaimability checks (and therefore contributes nothing to its
    /// ancestors' `unreclaimable_count` / `reclaim_nodes`).
    pub(super) fn opaque_overlay(&self, key: Key) -> bool {
        let node = &self.nodes[key as usize];
        node.is_overlay() && !node.created
    }

    /// Whether `key` itself (ignoring descendants and dynamic `holders`) must
    /// keep its native view across scroll culling.
    fn node_keeps_view(&self, key: Key) -> bool {
        use crate::tailwind::state;
        const LIVE: u16 = state::PRESSED | state::HOVERED | state::FOCUSED | state::FOCUS_WITHIN;
        let node = &self.nodes[key as usize];
        matches!(
            node.kind,
            Kind::Input
                | Kind::WebView
                | Kind::Video
                | Kind::PluginSurface
                | Kind::Native
                | Kind::Canvas
                | Kind::Shader
                | Kind::GpuView
                | Kind::Scroll
                | Kind::List
                | Kind::Stack
        ) || node.kind.is_root()
            || node.rare().component.is_some()
            // Its animation bindings go with its view.
            || !node.rare().animated.is_empty()
            || node.states & LIVE != 0
            || node.layout.is_some() && self.never_culled(key)
    }

    /// Propagates `(delta_unreclaimable, delta_nodes)` upward starting at
    /// `key`, stopping at any uncreated overlay.
    pub(super) fn adjust_reclaim_ancestors(
        &mut self,
        mut key: Key,
        delta_unreclaimable: i32,
        delta_nodes: i32,
    ) {
        if delta_unreclaimable == 0 && delta_nodes == 0 {
            return;
        }
        while key != NO_KEY {
            let node = &mut self.nodes[key as usize];
            node.unreclaimable_count = node
                .unreclaimable_count
                .wrapping_add_signed(delta_unreclaimable);
            node.reclaim_nodes = node.reclaim_nodes.wrapping_add_signed(delta_nodes);
            if node.is_overlay() && !node.created {
                break;
            }
            key = node.parent;
        }
    }

    /// Recomputes `key.reclaim_self` and propagates any delta up its ancestors.
    pub(super) fn sync_reclaim_self(&mut self, key: Key) {
        let now = self.node_keeps_view(key);
        let was = self.nodes[key as usize].reclaim_self;
        if now == was {
            return;
        }
        self.nodes[key as usize].reclaim_self = now;
        let delta = if now { 1 } else { -1 };
        self.adjust_reclaim_ancestors(key, delta, 0);
        self.reclaim_epoch = self.reclaim_epoch.wrapping_add(1);
    }

    /// Every ancestor of `holders` (not crossing uncreated overlays): any node
    /// in this set holds a dynamic view-keeper and cannot be reclaimed.
    fn holder_ancestors(&self, holders: &[Key]) -> rustc_hash::FxHashSet<Key> {
        let mut set = rustc_hash::FxHashSet::default();
        for &h in holders {
            let mut k = h;
            while k != NO_KEY {
                let node = &self.nodes[k as usize];
                if node.is_overlay() && !node.created {
                    break;
                }
                if !set.insert(k) {
                    break;
                }
                k = node.parent;
            }
        }
        set
    }

    /// O(1) check whether made `key`'s views may be reclaimed.
    fn reclaimable_fast(
        &self,
        key: Key,
        holder_ancestors: &rustc_hash::FxHashSet<Key>,
        #[allow(unused_variables)] holders: &[Key],
    ) -> bool {
        let node = &self.nodes[key as usize];
        let fast = node.unreclaimable_count == 0
            && node.reclaim_nodes <= RECLAIM_MAX_NODES as u32
            && (holder_ancestors.is_empty() || !holder_ancestors.contains(&key));
        #[cfg(all(test, debug_assertions))]
        debug_assert_eq!(
            fast,
            self.reclaimable_reference(key, holders),
            "reclaimable_fast diverged from reference DFS for key={key} id={} (unreclaimable_count={}, reclaim_nodes={})",
            node.id,
            node.unreclaimable_count,
            node.reclaim_nodes
        );
        fast
    }

    /// Reference DFS for debug-test verification of `reclaimable_fast`.
    #[cfg(all(test, debug_assertions))]
    fn reclaimable_reference(&self, key: Key, holders: &[Key]) -> bool {
        let mut stack = vec![key];
        let mut seen = 0;
        while let Some(k) = stack.pop() {
            let node = &self.nodes[k as usize];
            if node.is_overlay() && !node.created {
                continue;
            }
            seen += 1;
            if seen > RECLAIM_MAX_NODES {
                return false;
            }
            if self.node_keeps_view(k) || holders.contains(&k) {
                return false;
            }
            stack.extend(node.children.iter().copied());
        }
        true
    }

    /// Gives up the views of made `key`'s subtree: it is culled again, its
    /// layout and measurements kept, and made again as it comes near.
    fn reclaim(&mut self, key: Key) {
        // The parent stays mounted and may lose its last overflowing child.
        self.queue_parent_overflow(key);
        let id = self.nodes[key as usize].id;
        self.mount.push(MountItem::Remove { id });
        // Children first, each from the view it is in.
        let mut order = std::mem::take(&mut self.cull_reclaim_order);
        let mut stack = std::mem::take(&mut self.cull_reclaim_stack);
        order.clear();
        stack.clear();
        stack.push(key);
        while let Some(k) = stack.pop() {
            let node = &self.nodes[k as usize];
            if !node.created {
                continue;
            }
            order.push(k);
            stack.extend(node.children.iter().copied());
        }
        // The overlays in it go out of the view, shown or not.
        self.queue_overlays_in(key, true);
        for &k in order.iter().rev() {
            if !self.columns.is_empty() {
                self.columns.remove(&k);
            }
            let node = &mut self.nodes[k as usize];
            node.created = false;
            node.culled = true;
            node.emitted = None;
            node.set_rare(None, |r| &mut r.overflow);
            let (id, layout, text) = (node.id, node.layout, node.kind == Kind::Text);
            self.mount.push(MountItem::Delete { id });
            if text
                && let Some(layout) = layout
                && let Some(super::LeafContext::Text(cx)) = self.layout.get_node_context_mut(layout)
            {
                // Its next view gets its text again.
                cx.laid_out = None;
            }
        }
        self.cull_reclaim_order = order;
        self.cull_reclaim_stack = stack;
        if !self.cull_walking {
            self.invalidate_parent_column(key);
        }
        self.tree_order_changed |= self.track_tree_order;
        self.tab_places_stale = true;
    }

    /// View `key` is the placeholder of an `<Each>` row
    /// ([`crate::Op::Placeholder`]).
    pub(super) fn placeholder(&mut self, key: Key) {
        let node = &mut self.nodes[key as usize];
        if node.placeholder || node.kind != Kind::View {
            return;
        }
        node.placeholder = true;
        let id = node.id;
        let born = self.measure_cache.commit_seq;
        self.placeholders.push((key, id, None));
        self.placeholder_born.insert(id, born);
        if let Some(layout) = node.layout {
            let mut style = self.layout.style(layout).clone();
            style.size.height = taffy::Dimension::length(PLACEHOLDER_HEIGHT);
            self.layout.set_style(layout, style);
        }
    }

    /// Asks JS (or the Rust `each` it stands in for) to render the row of
    /// placeholder `key` (once).
    pub(super) fn ask_row(&mut self, key: Key) {
        let node = &mut self.nodes[key as usize];
        if !node.row_asked {
            node.row_asked = true;
            match self.rust_rows.remove(&node.id) {
                Some(row) => self.rust_asked.push(row),
                None => self.asked_rows.push(node.id),
            }
        }
    }

    /// View `id`, new, stands in for a row of a Rust `each` that `row`
    /// makes (`ElKind::RowPlaceholder`).
    pub(super) fn row_placeholder(&mut self, id: crate::NodeId, row: std::rc::Rc<dyn Fn()>) {
        match self.key(id) {
            Ok(key) if self.nodes[key as usize].kind == Kind::View => {
                self.placeholder(key);
                self.rust_rows.insert(id, row);
            }
            // Not a view that can wait: its row is made now.
            _ => self.rust_asked.push(row),
        }
    }

    /// Makes the Rust rows asked for ([`Core::ask_row`]): their `each`s
    /// queue them as patches, applied with the views'.
    pub(super) fn make_rust_rows(&mut self) {
        if self.rust_asked.is_empty() {
            return;
        }
        let rows = std::mem::take(&mut self.rust_asked);
        let _entered = self.components.runtime.enter();
        crate::element::batch(|| {
            for row in rows {
                row();
            }
        });
    }

    /// Whether placeholder `id` was created in an earlier commit and
    /// therefore had its estimated height shown before being replaced.
    /// Removes the record as the placeholder is torn down.
    pub(super) fn take_placeholder_from_earlier_commit(&mut self, id: crate::NodeId) -> bool {
        self.placeholder_born
            .remove(&id)
            .is_none_or(|born| born < self.measure_cache.commit_seq)
    }

    /// Sizes each placeholder as the rows rendered beside it are on
    /// average (as lists estimate rows not measured); whether any changed
    /// (then laid out again).
    ///
    /// A placeholder stands in the flow of its parent for its row. Rows
    /// placed absolutely (the window a virtualized view renders of a long
    /// list) leave no flow to estimate them in: their placeholders would
    /// stack at the top of the parent, far from where their rows go, and
    /// a viewport scrolled away from there would never ask for them. A
    /// placeholder whose rendered siblings are all absolutely placed asks
    /// for its row now instead. A virtualized view hands its `each` only
    /// the rows near its viewport, so that makes a few rows; an `each` of
    /// a whole long list placed absolutely makes all its rows at once, as
    /// without culling.
    ///
    /// Rows that share the room their placeholders leave them (a row of
    /// views that grow into it) are sized by them in turn: sized 8, the
    /// placeholders leave their rows 7, and sized 7, 8. A placeholder that
    /// would go back to the size it had before, without settling in
    /// between, keeps the one it has, or it would be sized again at every
    /// layout, and culling, which waits for placeholders to settle
    /// (`Core::commit_round`), would never look.
    pub(super) fn size_placeholders(&mut self) -> bool {
        let mut sizes: Vec<(Key, Option<Rendered>)> = Vec::new();
        let mut changed = false;
        let mut settle_anchor = false;
        let mut i = 0;
        while i < self.placeholders.len() {
            let (key, id, before) = self.placeholders[i];
            // Released (its key may be another node's now).
            if !self
                .nodes
                .get(key as usize)
                .is_some_and(|n| n.id == id && n.placeholder)
            {
                self.rust_rows.remove(&id);
                self.placeholder_born.remove(&id);
                self.placeholders.swap_remove(i);
                continue;
            }
            i += 1;
            let node = &self.nodes[key as usize];
            let (parent, layout) = (node.parent, node.layout);
            // Its row replaces it soon.
            let Some(layout) = layout.filter(|_| parent != NO_KEY && !node.row_asked) else {
                continue;
            };
            let size = match sizes.iter().find(|(p, _)| *p == parent) {
                Some(&(_, size)) => size,
                None => {
                    let size = self.rendered_size(parent);
                    sizes.push((parent, size));
                    size
                }
            };
            let (width, height) = match size {
                Some(Rendered::Flow(width, height)) => (width, height),
                Some(Rendered::Placed) => {
                    self.ask_row(key);
                    continue;
                }
                None => continue,
            };
            let style = self.layout.style(layout);
            let settled = |size: taffy::Size<taffy::Dimension>| {
                near(size.width, width) && near(size.height, height)
            };
            if settled(style.size) {
                // Settled, it may go back for good later.
                self.placeholders[i - 1].2 = None;
                continue;
            }
            if before.is_some_and(settled) {
                continue;
            }
            self.placeholders[i - 1].2 = Some(style.size);
            let mut style = style.clone();
            style.size = taffy::Size {
                width: taffy::Dimension::length(width),
                height: taffy::Dimension::length(height),
            };
            self.layout.set_style(layout, style);
            changed = true;
            settle_anchor |= self
                .placeholder_born
                .get(&id)
                .is_none_or(|&born| born < self.measure_cache.commit_seq);
        }
        if changed {
            self.needs_layout = true;
            self.placeholders_resized = true;
            // What the scroll views show stays where it is when previously
            // committed placeholders settle to their siblings' average size.
            if settle_anchor {
                self.resize_settling = true;
            }
        }
        changed
    }

    /// How `parent` lays out the visible children rendered in it that are
    /// not placeholders: the average size of those in its flow, or that all
    /// of them are placed absolutely; `None` without any.
    fn rendered_size(&self, parent: Key) -> Option<Rendered> {
        let (mut width, mut height, mut count) = (0.0f32, 0.0f32, 0u32);
        let mut placed = false;
        for &child in &self.nodes[parent as usize].children {
            let node = &self.nodes[child as usize];
            let Some(layout) = node.layout else { continue };
            // An invisible child is no row to take a size from: a windowed
            // list's spacer stands for all the rows it leaves out.
            if node.placeholder
                || node.view_style.hidden
                || node.is_layout_root()
                || node.is_overlay()
                || self.layout.displays_none(layout)
            {
                continue;
            }
            if self.layout.style(layout).position == Position::Absolute {
                placed = true;
                continue;
            }
            let size = self.layout.unrounded_layout(layout).size;
            width += size.width;
            height += size.height;
            count += 1;
        }
        if count > 0 {
            Some(Rendered::Flow(
                (width / count as f32).round(),
                (height / count as f32).round(),
            ))
        } else {
            placed.then_some(Rendered::Placed)
        }
    }
}

/// Whether `dimension` is a length within 5% (and a point) of `value`: a
/// placeholder close to its estimate keeps its size.
fn near(dimension: taffy::Dimension, value: f32) -> bool {
    let raw = dimension.into_raw();
    raw.tag() == taffy::CompactLength::LENGTH_TAG
        && (raw.value() - value).abs() < (value * 0.05).max(1.0)
}

/// How far a scrolling view reaches ahead the way it moves, in points
/// along x and y (`ScrollState::lead`).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Lead(f32, f32);

impl Lead {
    /// Rectangle `r` (left, top, right, bottom) reaching as far ahead.
    pub(super) fn widen(self, r: (f32, f32, f32, f32)) -> (f32, f32, f32, f32) {
        (
            r.0 + self.0.min(0.0),
            r.1 + self.1.min(0.0),
            r.2 + self.0.max(0.0),
            r.3 + self.1.max(0.0),
        )
    }
}

impl super::ScrollState {
    /// How far ahead of its viewport (`w` by `h`) `steps` of the user's
    /// last step reach, at most [`LEAD_MAX`] viewports; none after a
    /// longer step (a jump).
    pub(super) fn lead(&self, w: f32, h: f32, steps: f32) -> Lead {
        let along = |step: f32, size: f32| match step.abs() <= size * LEAD_MAX {
            true => (step * steps).clamp(-size * LEAD_MAX, size * LEAD_MAX),
            false => 0.0,
        };
        Lead(along(self.step.0, w), along(self.step.1, h))
    }
}

#[cfg(test)]
mod perf {
    use std::{
        hint::black_box,
        sync::Arc,
        time::{Duration, Instant},
    };

    use super::*;
    use crate::{
        AttributedText, StyleValue, TextLayout,
        geometry::{Points, Size, point, px},
        ops::{NodeId, Op, Tag},
        style::{Style, StylePatch},
    };

    const ROOT_ID: NodeId = 1;

    struct BenchText;

    impl TextEngine for BenchText {
        type Prepared = ();

        fn prepare(&self, _: &AttributedText) {}

        fn measure(&self, _: &(), _: Option<Points>) -> Size<Points> {
            Size::new(px(48.0), px(16.0))
        }

        fn layout(&self, _: &(), _: Size<Points>) -> TextLayout {
            TextLayout(Arc::new(()))
        }
    }

    fn style_op(id: NodeId, pairs: &[(&str, StyleValue<'_>)]) -> Op {
        let mut style = Box::<Style>::default();
        let mut patch = StylePatch::default();
        for &(k, v) in pairs {
            patch.set(&mut style, k, v).unwrap();
        }
        Op::SetStyle { id, style, patch }
    }

    fn apply(c: &mut Core<BenchText>, ops: Vec<Op>) {
        for op in ops {
            c.apply(op).unwrap();
        }
    }

    fn build_culled_column(rows: u32) -> (Core<BenchText>, NodeId, NodeId, NodeId, NodeId) {
        let mut c = Core::new(BenchText, Size::new(px(400.0), px(800.0)));
        let header_id: NodeId = 2;
        let header_text_id: NodeId = 3;
        let scroll_id: NodeId = 4;
        let wrapper_id: NodeId = 5;
        let mut ops = vec![
            Op::Create {
                id: header_id,
                tag: Tag::View,
            },
            style_op(
                header_id,
                &[
                    ("width", StyleValue::Number(400.0)),
                    ("height", StyleValue::Number(40.0)),
                ],
            ),
            Op::Insert {
                parent: ROOT_ID,
                child: header_id,
                before: None,
            },
            Op::CreateText {
                id: header_text_id,
                text: "100.00".into(),
            },
            Op::Insert {
                parent: header_id,
                child: header_text_id,
                before: None,
            },
            Op::Create {
                id: scroll_id,
                tag: Tag::Scroll,
            },
            style_op(
                scroll_id,
                &[
                    ("width", StyleValue::Number(400.0)),
                    ("height", StyleValue::Number(760.0)),
                ],
            ),
            Op::Insert {
                parent: ROOT_ID,
                child: scroll_id,
                before: None,
            },
            Op::Create {
                id: wrapper_id,
                tag: Tag::View,
            },
            style_op(
                wrapper_id,
                &[
                    ("width", StyleValue::Number(400.0)),
                    ("height", StyleValue::Number(rows as f32 * 40.0)),
                ],
            ),
            Op::Insert {
                parent: scroll_id,
                child: wrapper_id,
                before: None,
            },
        ];
        let first_row_id: NodeId = 10;
        for i in 0..rows {
            let row = 10 + i;
            ops.push(Op::Create {
                id: row,
                tag: Tag::View,
            });
            ops.push(style_op(
                row,
                &[
                    ("width", StyleValue::Number(400.0)),
                    ("height", StyleValue::Number(40.0)),
                ],
            ));
            ops.push(Op::Insert {
                parent: wrapper_id,
                child: row,
                before: None,
            });
        }
        apply(&mut c, ops);
        let _ = c.commit();
        (c, header_id, header_text_id, scroll_id, first_row_id)
    }

    fn bench_case(name: &str, iters: u32, mut f: impl FnMut(u32)) {
        for i in 0..16 {
            f(i);
        }
        let mut samples = [Duration::ZERO; 7];
        for sample in &mut samples {
            let start = Instant::now();
            for i in 0..iters {
                f(i);
            }
            *sample = start.elapsed() / iters;
        }
        samples.sort_unstable();
        eprintln!(
            "{name}: min / median {} / {} ns",
            samples[0].as_nanos(),
            samples[3].as_nanos(),
        );
    }

    /// Verifies that unrelated ops and relayouts keep a long culled column's
    /// cached [`Column`] intact, while direct-child frame, structure, transform,
    /// and sticky changes invalidate it and match fresh scans.
    #[test]
    fn column_cache_survives_unrelated_updates_and_invalidates_locally() {
        let rows = 128u32;
        let (mut c, header, header_text, scroll, first_row) = build_culled_column(rows);
        let wrapper_key = c.key(5).unwrap();
        c.set_scroll_offset(scroll, point(Points::ZERO, Points(1200.0)), 0);
        let _ = c.commit();
        assert!(matches!(
            c.columns.get(&wrapper_key),
            Some(Column::Stacked {
                horizontal: false,
                ..
            })
        ));
        let ptr_before = match c.columns.get(&wrapper_key) {
            Some(Column::Stacked { starts, .. }) => starts.as_ptr(),
            _ => unreachable!(),
        };

        // Unrelated text update + scroll must keep the exact same cached Vec allocation.
        c.apply(Op::SetText {
            id: header_text,
            text: "102.50".into(),
        })
        .unwrap();
        c.set_scroll_offset(scroll, point(Points::ZERO, Points(1240.0)), 0);
        let _ = c.commit();
        let ptr_after_text = match c.columns.get(&wrapper_key) {
            Some(Column::Stacked { starts, .. }) => starts.as_ptr(),
            _ => unreachable!(),
        };
        assert_eq!(ptr_before, ptr_after_text);

        // Unrelated header relayout + scroll must also keep the cached column intact.
        c.apply(style_op(
            header,
            &[
                ("width", StyleValue::Number(360.0)),
                ("height", StyleValue::Number(40.0)),
            ],
        ))
        .unwrap();
        c.set_scroll_offset(scroll, point(Points::ZERO, Points(1280.0)), 0);
        let _ = c.commit();
        let ptr_after_relayout = match c.columns.get(&wrapper_key) {
            Some(Column::Stacked { starts, .. }) => starts.as_ptr(),
            _ => unreachable!(),
        };
        assert_eq!(ptr_before, ptr_after_relayout);

        // Direct child transform breaks plain stacking: must invalidate to Walked.
        c.apply(style_op(
            first_row,
            &[
                ("width", StyleValue::Number(400.0)),
                ("height", StyleValue::Number(40.0)),
                ("transform", StyleValue::Str("translateY(10px)")),
            ],
        ))
        .unwrap();
        assert!(!c.columns.contains_key(&wrapper_key));
        c.set_scroll_offset(scroll, point(Points::ZERO, Points(1320.0)), 0);
        let _ = c.commit();
        assert!(matches!(c.columns.get(&wrapper_key), Some(Column::Walked)));

        // Clearing the transform restores Stacked on the next cull pass.
        c.apply(style_op(
            first_row,
            &[
                ("width", StyleValue::Number(400.0)),
                ("height", StyleValue::Number(40.0)),
            ],
        ))
        .unwrap();
        assert!(!c.columns.contains_key(&wrapper_key));
        c.set_scroll_offset(scroll, point(Points::ZERO, Points(1360.0)), 0);
        let _ = c.commit();
        assert!(matches!(
            c.columns.get(&wrapper_key),
            Some(Column::Stacked { .. })
        ));

        // Direct child resize invalidates the cached column and updates its geometry.
        c.apply(style_op(
            first_row,
            &[
                ("width", StyleValue::Number(400.0)),
                ("height", StyleValue::Number(60.0)),
            ],
        ))
        .unwrap();
        c.set_scroll_offset(scroll, point(Points::ZERO, Points(1400.0)), 0);
        let _ = c.commit();
        match c.columns.get(&wrapper_key) {
            Some(Column::Stacked { ends, .. }) => assert_eq!(ends[0], 60.0),
            _ => panic!("expected Stacked column after resize"),
        }

        // Toggling content culling off and back on must not leave stale `made` spans.
        c.set_content_culling(false);
        let _ = c.commit();
        c.set_content_culling(true);
        c.set_scroll_offset(scroll, point(Points::ZERO, Points(0.0)), 0);
        let _ = c.commit();
        assert!(matches!(
            c.columns.get(&wrapper_key),
            Some(Column::Stacked { .. })
        ));
    }

    /// `cargo test --release -p nsh-core --lib bench_cull_local_invalidation -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_cull_local_invalidation() {
        let rows = 20_000u32;

        // 1. Unrelated header text tick + scroll step on a 20k culled column.
        {
            let (mut c, _header, header_text, scroll, _first_row) = build_culled_column(rows);
            let mut y = 2000.0f32;
            c.set_scroll_offset(scroll, point(Points::ZERO, Points(y)), 0);
            let _ = c.commit();
            bench_case("unrelated_text_and_scroll_20k", 200, |i| {
                y = if y > 20_000.0 { 2000.0 } else { y + 10.0 };
                let text = if i % 2 == 0 { "101.25" } else { "101.30" };
                c.apply(Op::SetText {
                    id: header_text,
                    text: text.into(),
                })
                .unwrap();
                c.set_scroll_offset(scroll, point(Points::ZERO, Points(y)), 0);
                black_box(c.commit());
            });
        }

        // 2. Unrelated header relayout (width toggle) + scroll step on a 20k culled column.
        {
            let (mut c, header, _header_text, scroll, _first_row) = build_culled_column(rows);
            let mut y = 2000.0f32;
            c.set_scroll_offset(scroll, point(Points::ZERO, Points(y)), 0);
            let _ = c.commit();
            bench_case("unrelated_relayout_and_scroll_20k", 200, |i| {
                y = if y > 20_000.0 { 2000.0 } else { y + 10.0 };
                let w = if i % 2 == 0 { 380.0 } else { 400.0 };
                c.apply(style_op(
                    header,
                    &[
                        ("width", StyleValue::Number(w)),
                        ("height", StyleValue::Number(40.0)),
                    ],
                ))
                .unwrap();
                c.set_scroll_offset(scroll, point(Points::ZERO, Points(y)), 0);
                black_box(c.commit());
            });
        }

        // 3. Control: pure scroll step with no ops.
        {
            let (mut c, _header, _header_text, scroll, _first_row) = build_culled_column(rows);
            let mut y = 2000.0f32;
            c.set_scroll_offset(scroll, point(Points::ZERO, Points(y)), 0);
            let _ = c.commit();
            bench_case("scroll_only_control_20k", 200, |_| {
                y = if y > 20_000.0 { 2000.0 } else { y + 10.0 };
                c.set_scroll_offset(scroll, point(Points::ZERO, Points(y)), 0);
                black_box(c.commit());
            });
        }

        // 4. Control: genuine column child resize + scroll.
        {
            let (mut c, _header, _header_text, scroll, first_row) = build_culled_column(rows);
            let mut y = 2000.0f32;
            c.set_scroll_offset(scroll, point(Points::ZERO, Points(y)), 0);
            let _ = c.commit();
            bench_case("column_row_resize_control_20k", 50, |i| {
                y = if y > 20_000.0 { 2000.0 } else { y + 10.0 };
                let h = if i % 2 == 0 { 42.0 } else { 40.0 };
                c.apply(style_op(
                    first_row,
                    &[
                        ("width", StyleValue::Number(400.0)),
                        ("height", StyleValue::Number(h)),
                    ],
                ))
                .unwrap();
                c.set_scroll_offset(scroll, point(Points::ZERO, Points(y)), 0);
                black_box(c.commit());
            });
        }
    }
}
