//! The core's layout tree: Taffy's algorithms (flexbox, grid, block, out of
//! flow) run over nodes the core keeps, through Taffy's low-level traits,
//! as `TaffyTree` runs them over its own (`TaffyView`, which this follows
//! call for call). What the core does differently is its own:
//!
//! - **dirty marking goes up to the root, always.** `TaffyTree::mark_dirty`
//!   stops at the first node whose cache is already empty, taking its
//!   ancestors for dirty too; a node of a `display: none` subtree or an
//!   absolutely positioned one always has an empty cache while the nodes
//!   above keep theirs, so a change there was never laid out.
//! - **no hoisted children.** Taffy records, on each containing block, the
//!   absolutely positioned nodes it laid out, for its rounding pass alone;
//!   the core rounds layouts itself (`core::rounded`), so nothing is kept,
//!   and nothing can go stale.
//! - **no rounding**: [`LayoutTree::unrounded_layout`] is what the
//!   algorithms computed.
//! - **relayout boundaries.** A change inside a node whose size its content
//!   cannot change (out-of-flow with definite size/insets, or an in-flow flex
//!   item whose main and cross sizes do not depend on its descendants — fixed
//!   points, percentages of a definite ancestor, `flex-1` / definite flex basis
//!   with non-content minimum, or stretched cross size in a single-line
//!   definite flex container, without baseline alignment or aspect ratio:
//!   [`LayoutTree::is_boundary`]) dirties nothing above it:
//!   [`LayoutTree::relayout_boundaries`] lays its subtree out again with what
//!   its parent gave it last time, updates its own scrollable overflow when
//!   overflow is contained on that axis (a scroll view or `overflow: hidden`),
//!   and only when what its parent reads differs is its parent laid out again.
//!   A large page with values changing often costs what changes, not what the
//!   page is.
//! - **leaves that measure as before.** A leaf whose content changed (its
//!   text) dirties nothing when it measures the same for every input the
//!   layout asked of it since its cache was last cleared
//!   ([`LayoutTree::measures_as_before`]): every layout above was computed
//!   from those answers alone, so all of them stand. A price that keeps its
//!   width, a wrapped paragraph that keeps its lines, cost their text. An
//!   answer whose scrollable overflow alone changed, inside the leaf's box,
//!   is the same to every layout above ([`answers_alike`]): a label
//!   stretched across a column whose text grows or shrinks within it, and a
//!   text a scroll view makes as it comes near, measured for real where it
//!   was estimated, cost no layout either.
//! - **holders laid out through.** A holder of the app's JSX in a Rust
//!   component's tree (a slot's, a render's: [`LayoutTree::set_holder`])
//!   that nothing styles and holds one node is not a box of its own: that
//!   node is laid out in its place, an item of the holder's parent, so the
//!   app's `flex: 1`, `alignSelf` or `margin-left: auto` on it act in the
//!   component's layout as on a child of its own. The holder takes the
//!   node's box, and the node sits at its origin
//!   ([`LayoutPartialTree::set_unrounded_layout`]): its native view stays
//!   the holder's child, with the frame it would have as the parent's.
//! - **layouts cached by what they read of the parent's size.** Taffy keys
//!   a node's layout by its parent's size, which the node reads only for
//!   percentages of its own size and, across, of its padding, border and
//!   margins ([`reads_parent`]). Each row of a column whose height changed
//!   (a row above it grew, a text a scroll view makes measured for real)
//!   missed its cache, and all of them were laid out again; keyed without
//!   the sides of its parent it does not read, a row keeps its layout.

use std::{
    hash::{Hash, Hasher},
    num::NonZeroU8,
    rc::Rc,
};

use rustc_hash::FxHasher;
use taffy::{
    AlignItems, AlignSelf, AvailableSpace, BlockContext, BoxGenerationMode, BoxSizing, CacheTree,
    CompactLength, Contain, ContainingBlockClaims, CoreStyle, DetailedGridInfo, DetailedLayoutInfo,
    Dimension, Direction, Display, FlexDirection, FlexWrap, FlexboxItemStyle, Layout,
    LayoutBlockContainer, LayoutContainingBlock, LayoutFlexboxContainer, LayoutGridContainer,
    LayoutInput, LayoutOutput, LayoutPartialTree, LengthPercentage, LengthPercentageAuto,
    MaybeMath, MaybeResolve, NodeId, Overflow, Point, Position, Rect, RequestedAxis, ResolveOrZero,
    RunMode, Size, SizingMode, Style, TraversePartialTree, TraverseTree, compute_block_layout,
    compute_cached_layout, compute_flexbox_layout, compute_grid_layout, compute_hidden_layout,
    compute_oof_layout, compute_root_layout,
};

use super::{
    layout_cache::{LayoutCache, Widths},
    terminal_layout::{self, Grid, Role},
};
use crate::chunked_slab::Slab;

/// A node: its style, place in the tree, cache and layout, and what
/// measures it when it is a leaf.
struct LayoutNode<C> {
    /// Shared with the nodes styled alike ([`LayoutTree::share`]): most of
    /// a page's views are laid out with one of a few styles, and a style is
    /// large.
    style: Rc<Style>,
    /// The set of [`LayoutTree::shared`] its style was put in when it got
    /// it, or [`NOT_SHARED`]: where to find the cache's hold on a style no
    /// other node has ([`LayoutTree::own_style`]).
    shared_set: u8,
    /// How many of its last restyles in a row gave it a style no node had
    /// ([`OWN_AFTER`]): a node restyled anew each time (an animated `left`)
    /// keeps its later styles to itself, and shares again every
    /// [`SHARE_EVERY`] restyles.
    misses: u8,
    /// Whether its style reads its parent's width and height
    /// ([`reads_parent`]): its cached layouts are keyed by those it reads
    /// only.
    reads_parent: Size<bool>,
    /// Whether a layout of it since its cache was last cleared depended on
    /// its parent's width being known, whatever it was: its cached layouts
    /// are keyed by that too (`compute_flex_layout`).
    asks_parent: bool,
    /// What only a terminal's layout keeps of it ([`Terminal`]): boxed,
    /// as off a terminal no node has one.
    terminal: Option<Box<Terminal>>,
    /// In a terminal a control has no border and some nodes are left out
    /// ([`LayoutTree::set_role`]). Kept inline: every text has one off a
    /// terminal too.
    role: Role,
    parent: Link,
    /// The list a cell is a row of: a cell is laid out apart, a root
    /// ([`LayoutTree::set_host`]).
    host: Link,
    children: Vec<NodeId>,
    cache: LayoutCache,
    unrounded: Layout,
    detailed: DetailedLayoutInfo,
    /// What measures a leaf: boxed, as only leaves have one and it is
    /// large.
    context: Option<Box<C>>,
    /// The core's node it lays out ([`LayoutTree::set_tag`]).
    tag: Option<u32>,
    /// What its parent's last full layout gave it and what it gave back:
    /// what a boundary is laid out again with, and compared to, and what
    /// its cache answers that layout with while it stands
    /// ([`LayoutCache::get`]), so the output is kept once.
    last: Option<(LayoutInput, LayoutOutput)>,
    /// It is a boundary waiting in [`LayoutTree::dirty_boundaries`].
    queued: bool,
    /// A holder of the app's JSX ([`LayoutTree::set_holder`]).
    holder: bool,
    /// Its style is a view's that nothing styles ([`unstyled`]); kept for
    /// holders only.
    unstyled: bool,
    /// A box of its own even as an unstyled holder of one node
    /// ([`LayoutTree::set_boxed`]).
    boxed: bool,
    /// Its layout, its style or its children changed, or a node's under it
    /// did, since the core last emitted its frame
    /// ([`LayoutTree::mark_stale`]); a stale node's ancestors are stale.
    stale: bool,
    /// Whether an ancestor's baseline alignment can read its first baseline,
    /// maintained incrementally ([`LayoutTree::sync_aligned`]).
    aligned: Aligned,
    /// Detached children wait in [`Self::children`] until compacted in one
    /// pass ([`LayoutTree::flush_detached`]).
    detached_children: bool,
    /// A leaf's answers to the inputs the layout asked of it since its
    /// cache was last cleared, each once: what the layouts above it were
    /// computed from. `None` once there were more than [`MEASURED`] to keep.
    measured: Option<Vec<(LayoutInput, LayoutOutput)>>,
}

/// What the core knows of a node that its style does not say, for a
/// terminal's layout.
#[derive(Default)]
struct Terminal {
    /// In a terminal, the border and padding its last full layout gave it
    /// ([`terminal_layout::Insets`]).
    insets: terminal_layout::Insets,
    /// In a terminal, whether its last full layout laid it out as its
    /// accessibility label (an icon button whose icon is left out), and
    /// how.
    labelled: terminal_layout::Labelled,
}

/// How many answers of a leaf [`LayoutNode::measured`] keeps: a layout asks
/// a few (its sizes under a measuring pass and the final one); more come of
/// many layouts at other sizes (a window resized), and are not worth
/// measuring again.
const MEASURED: usize = 8;

impl<C> LayoutNode<C> {
    fn new(style: Rc<Style>, context: Option<C>) -> Self {
        LayoutNode {
            reads_parent: reads_parent(&style),
            asks_parent: false,
            style,
            shared_set: NOT_SHARED,
            misses: 0,
            terminal: None,
            role: Role::default(),
            parent: Link::NONE,
            host: Link::NONE,
            children: Vec::new(),
            cache: LayoutCache::new(),
            unrounded: Layout::new(),
            stale: true,
            detailed: DetailedLayoutInfo::None,
            context: context.map(Box::new),
            tag: None,
            last: None,
            queued: false,
            holder: false,
            unstyled: false,
            boxed: false,
            aligned: Aligned::Edges,
            detached_children: false,
            measured: Some(Vec::new()),
        }
    }

    fn role(&self) -> Role {
        self.role
    }

    fn insets(&self) -> terminal_layout::Insets {
        self.terminal
            .as_ref()
            .map_or_else(Default::default, |t| t.insets)
    }

    fn terminal(&mut self) -> &mut Terminal {
        self.terminal.get_or_insert_with(Default::default)
    }

    /// Clears its cached layouts, and so what they were computed from.
    fn clear_cache(&mut self) {
        self.cache.clear();
        self.asks_parent = false;
        // `None` (tracking given up) tracks again; a kept buffer keeps its
        // capacity.
        self.measured.get_or_insert_with(Vec::new).clear();
    }
}

/// The layout nodes of a core, each with a context `C` its leaves are
/// measured with.
pub(crate) struct LayoutTree<C> {
    nodes: Slab<LayoutNode<C>>,
    /// Boundaries a change inside made dirty, to lay out again.
    dirty_boundaries: Vec<NodeId>,
    /// The Cell grid of a terminal surface: laid out in Cells there
    /// ([`terminal_layout`]).
    grid: Option<Grid>,
    /// What a leaf is measured with in a terminal: the algorithm resolves
    /// its sizes and insets in Cells itself ([`terminal_layout::compute`]).
    plain: Style,
    /// Bounded 4-way set-associative cache of recently used styles, lazily
    /// allocated on the first non-default style ([`LayoutTree::share`]).
    shared: Vec<SharedSet>,
    /// The style of an unstyled view (`crate::style::unstyled_layout()`),
    /// shared directly on node creation and by text-only nodes.
    default_style: Rc<Style>,
    /// Whether what measures a leaf stands for a replaced element of CSS, an
    /// image ([`LayoutTree::set_replaced`]).
    replaced: fn(&C) -> bool,
    /// How many nodes currently in the tree have `align-items: baseline` or
    /// `align-self: baseline`: when 0, baseline alignment updates are skipped.
    baseline_nodes: usize,
    /// How many layouts were computed rather than taken from a cache
    /// ([`crate::WorkCounts::layouts`]).
    pub(super) computed: u64,
    /// How many layouts were asked of the cache, computed or not
    /// ([`crate::WorkCounts::layout_cache_hits`]).
    pub(super) lookups: u64,
}

/// Number of sets in [`LayoutTree::shared`]: 128 sets × 4 ways = 512 cached
/// styles (8 KiB table, lazily allocated on the first non-default style).
const SHARED_SETS: usize = 128;
/// Associativity per set: 4 × 16 bytes = one 64-byte cache line, ordered
/// most-recently-used first.
const SHARED_WAYS: usize = 4;

type SharedSet = [Option<(u64, Rc<Style>)>; SHARED_WAYS];

/// [`LayoutNode::shared_set`] of a style not put in [`LayoutTree::shared`].
const NOT_SHARED: u8 = u8::MAX;
const _: () = assert!(SHARED_SETS <= NOT_SHARED as usize);
/// Restyles in a row to styles no node had after which a node alone in its
/// style keeps the next ones to itself ([`LayoutTree::set_style`]): three,
/// so a node that made a style others then took, or toggles to a style of
/// its own and back (hover), still shares.
const OWN_AFTER: u8 = 3;
/// A node keeping its styles to itself tries [`LayoutTree::shared`] again
/// once in this many restyles, so one that settles on a common style shares
/// it again.
const SHARE_EVERY: u8 = 64;

fn key(node: NodeId) -> usize {
    usize::from(node)
}

/// A node or none in four bytes, where an `Option<NodeId>` takes sixteen:
/// every node keeps its parent's.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Link(u32);

impl Link {
    const NONE: Link = Link(u32::MAX);

    fn to(node: NodeId) -> Self {
        let key = u32::try_from(key(node)).expect("fewer layout nodes than u32::MAX");
        assert!(key != u32::MAX, "fewer layout nodes than u32::MAX");
        Link(key)
    }

    fn get(self) -> Option<NodeId> {
        (self != Link::NONE).then(|| NodeId::from(self.0 as usize))
    }
}

impl<C> LayoutTree<C> {
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        LayoutTree {
            nodes: Slab::with_capacity(capacity),
            dirty_boundaries: Vec::new(),
            grid: None,
            plain: Style::DEFAULT,
            shared: Vec::new(),
            default_style: Rc::new(crate::style::unstyled_layout()),
            replaced: |_| false,
            baseline_nodes: 0,
            computed: 0,
            lookups: 0,
        }
    }

    /// Tells the leaves that are replaced elements by what measures them:
    /// their height gives them a width, and content does not enlarge one past
    /// its `aspectRatio`.
    pub(crate) fn set_replaced(&mut self, replaced: fn(&C) -> bool) {
        self.replaced = replaced;
    }

    /// `style`, shared with nodes styled alike via a bounded 4-way
    /// set-associative cache: rows of a list, cells of a table and runs of
    /// text repeat a bounded set of layout styles.
    pub(crate) fn share(&mut self, style: Style) -> Rc<Style> {
        self.share_in(style).0
    }

    /// [`Self::share`], with the set of [`Self::shared`] the style is in
    /// ([`NOT_SHARED`] for the default style) and whether it was there.
    fn share_in(&mut self, style: Style) -> (Rc<Style>, u8, bool) {
        if *self.default_style == style {
            return (self.default_style.clone(), NOT_SHARED, true);
        }
        let hash = hash_taffy_style(&style);
        if self.shared.is_empty() {
            self.shared = vec![[const { None }; SHARED_WAYS]; SHARED_SETS];
        }
        let index = (hash as usize) & (SHARED_SETS - 1);
        let at = index as u8;
        let set = &mut self.shared[index];
        for i in 0..SHARED_WAYS {
            let Some((h, ref s)) = set[i] else {
                // Entries stay packed at the front of the set, so the first
                // empty slot ends the search.
                let rc = Rc::new(style);
                set[i] = Some((hash, rc.clone()));
                set[..=i].rotate_right(1);
                return (rc, at, false);
            };
            if h == hash && **s == style {
                let rc = s.clone();
                if i > 0 {
                    set[..=i].rotate_right(1);
                }
                return (rc, at, true);
            }
        }
        // Evict the least-recently-used way (at the end) and insert at front.
        let rc = Rc::new(style);
        set[SHARED_WAYS - 1] = Some((hash, rc.clone()));
        set.rotate_right(1);
        (rc, at, false)
    }

    /// Whether `node` is the only node with its style, letting go of the
    /// cache's hold on it.
    fn own_style(&mut self, node: NodeId) -> bool {
        let n = &mut self.nodes[key(node)];
        match Rc::strong_count(&n.style) {
            1 => true,
            2 if n.shared_set != NOT_SHARED => {
                let set = &mut self.shared[n.shared_set as usize];
                let Some(i) = set
                    .iter()
                    .position(|e| e.as_ref().is_some_and(|(_, s)| Rc::ptr_eq(s, &n.style)))
                else {
                    // Evicted: the other holder is another node.
                    return false;
                };
                // Keep the entries packed at the front of the set.
                set[i] = None;
                set[i..].rotate_left(1);
                n.shared_set = NOT_SHARED;
                true
            }
            _ => false,
        }
    }

    fn insert(&mut self, style: Style, context: Option<C>, children: &[NodeId]) -> NodeId {
        if has_baseline(&style) {
            self.baseline_nodes += 1;
        }
        let (style, shared_set, _) = self.share_in(style);
        let mut node = LayoutNode::new(style, context);
        node.shared_set = shared_set;
        node.children = children.to_vec();
        let id = NodeId::from(self.nodes.insert(node));
        for &child in children {
            self.nodes[key(child)].parent = Link::to(id);
        }
        if !children.is_empty() && self.baseline_nodes > 0 {
            self.sync_children_aligned(id);
        }
        id
    }

    /// A new detached node using [`Self::default_style`] without scanning [`Self::shared`].
    pub(crate) fn new_default_leaf(&mut self, context: Option<C>) -> NodeId {
        debug_assert!(!has_baseline(&self.default_style));
        let node = LayoutNode::new(self.default_style.clone(), context);
        NodeId::from(self.nodes.insert(node))
    }

    /// A new detached node.
    pub(crate) fn new_leaf(&mut self, style: Style) -> NodeId {
        self.insert(style, None, &[])
    }

    /// A new detached node measured with `context`.
    pub(crate) fn new_leaf_with_context(&mut self, style: Style, context: C) -> NodeId {
        self.insert(style, Some(context), &[])
    }

    /// A new detached node holding `children` (detached nodes).
    pub(crate) fn new_with_children(&mut self, style: Style, children: &[NodeId]) -> NodeId {
        self.insert(style, None, children)
    }

    /// The Cell grid of a terminal surface, if it is one.
    pub(crate) fn grid(&self) -> Option<Grid> {
        self.grid.filter(|_| Grid::SUPPORTED)
    }

    /// Whether `node`'s last layout in a terminal laid it out as its
    /// accessibility label in place of its content (an icon button whose
    /// icon is left out), and how; `No` off a terminal.
    pub(crate) fn labelled(&self, node: NodeId) -> terminal_layout::Labelled {
        if self.grid().is_some() {
            self.nodes[key(node)]
                .terminal
                .as_ref()
                .map_or(terminal_layout::Labelled::No, |t| t.labelled)
        } else {
            terminal_layout::Labelled::No
        }
    }

    /// Lays out in a terminal's Cells from now on ([`terminal_layout`]),
    /// or in points with `None`: every node is laid out again. Returns
    /// whether it changed.
    pub(crate) fn set_grid(&mut self, grid: Option<Grid>) -> bool {
        if self.grid == grid {
            return false;
        }
        self.grid = grid;
        for (_, n) in self.nodes.iter_mut() {
            n.clear_cache();
            n.stale = true;
            n.last = None;
        }
        true
    }

    /// The room a list laid out in a terminal leaves its scroll bar across
    /// its cells, in points: a column (a row when horizontal) when it shows
    /// its indicator, as a scroll view's content does
    /// ([`terminal_layout::bar_room`]); none elsewhere.
    pub(crate) fn list_bar_room(&self, node: NodeId, horizontal: bool) -> f32 {
        let Some(grid) = self.grid() else {
            return 0.0;
        };
        let n = &self.nodes[key(node)];
        let own = n.unrounded;
        let parent = n.parent.get().map(|p| {
            let p = &self.nodes[key(p)];
            (p.insets(), p.unrounded.size.width)
        });
        terminal_layout::list_bar_room(n.role(), own, parent, horizontal, grid)
    }

    /// What the core knows of `node` (`Core::grid_role`): in a terminal a
    /// control has no border and what a terminal cannot show is left out.
    /// Returns whether its layout changed.
    pub(crate) fn set_role(&mut self, node: NodeId, role: Role) -> bool {
        if !Grid::SUPPORTED {
            return false;
        }
        let n = &mut self.nodes[key(node)];
        if n.role() == role {
            return false;
        }
        n.role = role;
        if self.grid().is_none() {
            return false;
        }
        // A role decides its parent's borders too (a box of text).
        let parent = self.nodes[key(node)].parent.get();
        self.mark_dirty(parent.unwrap_or(node));
        self.mark_dirty(node);
        true
    }

    /// Records that `node` lays out the core's node `tag`.
    pub(crate) fn set_tag(&mut self, node: NodeId, tag: u32) {
        self.nodes[key(node)].tag = Some(tag);
    }

    /// Frees `node`, detaching it from its parent; its children are left
    /// without one.
    pub(crate) fn remove(&mut self, node: NodeId) {
        if let Some(parent) = self.nodes[key(node)].parent.get()
            && !self.nodes[key(parent)].detached_children
        {
            // Once, as in `remove_child`: a child is in its parent once.
            let children = &mut self.nodes[key(parent)].children;
            if children.last() == Some(&node) {
                children.pop();
            } else if let Some((at, _)) = super::position_from_ends(children, &node) {
                children.remove(at);
            }
            if self.baseline_nodes > 0 && self.through(parent) {
                self.sync_children_aligned(parent);
            }
            self.mark_dirty(parent);
        }
        if self.nodes[key(node)].queued {
            self.dirty_boundaries.retain(|&b| b != node);
        }
        let link = Link::to(node);
        let removed = self.nodes.remove(key(node));
        if has_baseline(&removed.style) {
            self.baseline_nodes -= 1;
        }
        for child in removed.children {
            let Some(child_node) = self.nodes.get_mut(key(child)) else {
                continue;
            };
            if child_node.parent != link {
                continue;
            }
            child_node.parent = Link::NONE;
            if child_node.aligned == Aligned::Baseline
                || (self.baseline_nodes > 0 && self.through(child))
            {
                self.sync_aligned(child);
            }
        }
    }

    /// Whether `node` is out of the layout: `display: none`, or left out
    /// in a terminal ([`terminal_layout::LeftOut`]).
    pub(crate) fn displays_none(&self, node: NodeId) -> bool {
        let n = &self.nodes[key(node)];
        n.style.display == Display::None
            || (self.grid().is_some() && terminal_layout::left_out(&n.style, n.role().left_out))
    }

    /// `node`'s style.
    pub(crate) fn style(&self, node: NodeId) -> &Style {
        &self.nodes[key(node)].style
    }

    /// Records that `cell`, laid out apart (a root), is a row of `list`: in
    /// a terminal it keeps the padding its list's box reached across (a
    /// select's options in their popup's panel). Its cache is cleared when
    /// that changes.
    pub(crate) fn set_host(&mut self, cell: NodeId, list: NodeId) {
        let n = &mut self.nodes[key(cell)];
        if n.host != Link::to(list) {
            n.host = Link::to(list);
            n.clear_cache();
        }
    }

    /// Records that `node` holds the app's JSX in a Rust component's tree:
    /// unstyled and holding one node, it is laid out through (the module's
    /// docs).
    pub(crate) fn set_holder(&mut self, node: NodeId) {
        let n = &mut self.nodes[key(node)];
        if n.holder {
            return;
        }
        n.holder = true;
        n.unstyled = unstyled(&n.style);
        n.clear_cache();
        if self.baseline_nodes > 0 && self.through(node) {
            self.sync_children_aligned(node);
        }
        if let Some(parent) = self.nodes[key(node)].parent.get() {
            self.mark_dirty(parent);
        }
    }

    /// Keeps `node` a box of its own (`boxed`) even while it is a holder
    /// that nothing styles and holds one node: a component's root whose
    /// one child is its own and fills it (`flex: 1`), which laid out in the
    /// root's place would fill the root's parent instead
    /// ([`crate::Prop::OwnBox`]). Returns whether that changed.
    pub(crate) fn set_boxed(&mut self, node: NodeId, boxed: bool) -> bool {
        if self.nodes[key(node)].boxed == boxed {
            return false;
        }
        let was_through = self.baseline_nodes > 0 && self.through(node);
        let n = &mut self.nodes[key(node)];
        n.boxed = boxed;
        n.clear_cache();
        let parent = n.parent.get();
        if self.baseline_nodes > 0 && was_through != self.through(node) {
            self.sync_children_aligned(node);
        }
        if let Some(parent) = parent {
            self.mark_dirty(parent);
        }
        true
    }

    /// Computes whether `node`'s first baseline can be read by an ancestor's
    /// baseline alignment from its [`Self::layout_parent`]: `node` is in flow
    /// and displayed, and either that parent aligns it by `baseline` in a flex
    /// row or grid container, or that parent's own baseline is read further up
    /// without layout containment suppressing propagation.
    fn compute_aligned(&self, node: NodeId) -> Aligned {
        if self.baseline_nodes == 0 {
            return Aligned::Edges;
        }
        let Some(parent) = self.layout_parent(node) else {
            return Aligned::Edges;
        };
        let child_style = &self.nodes[key(node)].style;
        if child_style.position.is_out_of_flow() || child_style.display == Display::None {
            return Aligned::Edges;
        }
        let parent_node = &self.nodes[key(parent)];
        let parent_style = &parent_node.style;
        let align = child_style.align_self.unwrap_or(parent_style.align_items);
        if aligns_items_by_baseline(parent_style) && is_baseline(align) {
            return Aligned::Baseline;
        }
        if parent_style.contain.suppresses_baseline() {
            return Aligned::Edges;
        }
        parent_node.aligned
    }

    /// Updates `node`'s [`LayoutNode::aligned`] and propagates any change down
    /// its children, clearing cached layouts only for nodes entering
    /// [`Aligned::Baseline`] (whose cached [`Aligned::Edges`] layouts had no
    /// first baseline). Returns whether `node`'s children were synced.
    fn sync_aligned(&mut self, node: NodeId) -> bool {
        let next = self.compute_aligned(node);
        let prev = std::mem::replace(&mut self.nodes[key(node)].aligned, next);
        if prev != next {
            if next == Aligned::Baseline {
                self.nodes[key(node)].clear_cache();
            }
            self.sync_children_aligned(node);
            true
        } else if self.through(node) {
            // A pass-through holder's own style has no `align-self`, while the
            // child laid out in its place may: reach past the holder even when
            // the holder's own `aligned` stayed `Edges`.
            self.sync_children_aligned(node);
            true
        } else {
            false
        }
    }

    fn sync_children_aligned(&mut self, parent: NodeId) {
        if self.nodes[key(parent)].detached_children {
            self.flush_detached(parent);
        }
        let len = self.nodes[key(parent)].children.len();
        for i in 0..len {
            let child = self.nodes[key(parent)].children[i];
            self.sync_aligned(child);
        }
    }

    /// How many layout nodes there are.
    #[cfg(test)]
    pub(crate) fn node_count(&self) -> usize {
        self.nodes.len()
    }

    #[cfg(test)]
    pub(crate) fn assert_aligned_invariants(&self) {
        let expected_count = self
            .nodes
            .iter()
            .filter(|(_, n)| has_baseline(&n.style))
            .count();
        assert_eq!(self.baseline_nodes, expected_count, "baseline_nodes drift");
        for (idx, n) in self.nodes.iter() {
            let id = NodeId::from(idx);
            let mut expected = Aligned::Edges;
            let mut cur = id;
            while let Some(parent) = self.layout_parent(cur) {
                let child_style = &self.nodes[key(cur)].style;
                if child_style.position.is_out_of_flow() || child_style.display == Display::None {
                    break;
                }
                let parent_style = &self.nodes[key(parent)].style;
                let align = child_style.align_self.unwrap_or(parent_style.align_items);
                if aligns_items_by_baseline(parent_style) && is_baseline(align) {
                    expected = Aligned::Baseline;
                    break;
                }
                if parent_style.contain.suppresses_baseline() {
                    break;
                }
                cur = parent;
            }
            assert_eq!(n.aligned, expected, "aligned mismatch on layout node {idx}");
        }
    }

    /// Whether `node` is a holder laid out through: what its parent lays
    /// out in its place is its one child.
    fn through(&self, node: NodeId) -> bool {
        let n = &self.nodes[key(node)];
        n.holder && n.unstyled && !n.boxed && n.children.len() == 1
    }

    /// What is laid out in `node`'s place: `node`, or the node the holders
    /// it is are laid out through.
    pub(super) fn laid_out(&self, mut node: NodeId) -> NodeId {
        while self.through(node) {
            node = self.nodes[key(node)].children[0];
        }
        node
    }

    /// The node whose layout lays `node` out: its parent, above the holders
    /// laid out through.
    fn layout_parent(&self, node: NodeId) -> Option<NodeId> {
        let mut parent = self.nodes[key(node)].parent.get()?;
        while self.through(parent) {
            parent = self.nodes[key(parent)].parent.get()?;
        }
        Some(parent)
    }

    /// Replaces `node`'s style: its own size may change, so its parent is
    /// laid out again (whether it is a boundary or not). The style it has
    /// already changes nothing (a restyle that only changed colors), and
    /// no layout is needed for it: returns whether the style changed.
    /// A node whose last [`OWN_AFTER`] restyles were to styles no node had,
    /// and that is alone in its style, keeps the new one to itself: a node
    /// restyled every frame (an animated `left`) would otherwise hash each
    /// style and evict a shared one from [`Self::shared`] for a style no
    /// other node will have.
    pub(crate) fn set_style(&mut self, node: NodeId, style: Style) -> bool {
        let n = &self.nodes[key(node)];
        if *n.style == style {
            return false;
        }
        let misses = n.misses;
        let (style, shared_set, misses) = if (OWN_AFTER..SHARE_EVERY).contains(&misses)
            && self.own_style(node)
            && *self.default_style != style
        {
            (Rc::new(style), NOT_SHARED, misses + 1)
        } else {
            let (style, set, hit) = self.share_in(style);
            let misses = match (hit, misses) {
                (true, _) => 0,
                (false, SHARE_EVERY..) => OWN_AFTER,
                (false, m) => m + 1,
            };
            (style, set, misses)
        };
        self.apply_shared_style(node, style);
        let n = &mut self.nodes[key(node)];
        n.shared_set = shared_set;
        n.misses = misses;
        true
    }

    /// Replaces `node`'s style with an already-shared `Rc<Style>`, fast-pathing
    /// pointer equality and skipping `Self::shared` scans.
    pub(crate) fn set_style_shared(&mut self, node: NodeId, style: Rc<Style>) -> bool {
        let current = &self.nodes[key(node)].style;
        if Rc::ptr_eq(current, &style) || **current == *style {
            return false;
        }
        self.apply_shared_style(node, style);
        let n = &mut self.nodes[key(node)];
        n.shared_set = NOT_SHARED;
        n.misses = 0;
        true
    }

    fn apply_shared_style(&mut self, node: NodeId, style: Rc<Style>) {
        self.mark_stale(node);
        let was_through = self.through(node);
        let (had_baseline, has_baseline_now, new_unstyled, children_baseline_changed) = {
            let n = &self.nodes[key(node)];
            let old = &n.style;
            let had = has_baseline(old);
            let has = has_baseline(&style);
            let new_unstyled = n.holder && unstyled(&style);
            let children_changed = if self.baseline_nodes > 0 || has {
                aligns_items_by_baseline(old) != aligns_items_by_baseline(&style)
                    || is_baseline(old.align_items) != is_baseline(style.align_items)
                    || old.contain.suppresses_baseline() != style.contain.suppresses_baseline()
            } else {
                false
            };
            (had, has, new_unstyled, children_changed)
        };
        if has_baseline_now && !had_baseline {
            self.baseline_nodes += 1;
        } else if had_baseline && !has_baseline_now {
            self.baseline_nodes -= 1;
        }
        let n = &mut self.nodes[key(node)];
        if n.holder {
            n.unstyled = new_unstyled;
        }
        n.reads_parent = reads_parent(&style);
        n.style = style;
        n.clear_cache();
        if self.baseline_nodes > 0 || had_baseline {
            let synced_children = self.sync_aligned(node);
            if !synced_children && (children_baseline_changed || was_through != self.through(node))
            {
                self.sync_children_aligned(node);
            }
        }
        if let Some(parent) = self.nodes[key(node)].parent.get() {
            self.mark_dirty(parent);
        }
    }

    /// Replaces what measures `node`.
    pub(crate) fn set_node_context(&mut self, node: NodeId, context: Option<C>) {
        let n = &mut self.nodes[key(node)];
        match (&mut n.context, context) {
            // Kept where it is: a leaf's context changes with its content.
            (Some(old), Some(new)) => **old = new,
            (old, new) => *old = new.map(Box::new),
        }
        self.mark_dirty(node);
    }

    pub(crate) fn get_node_context(&self, node: NodeId) -> Option<&C> {
        self.nodes[key(node)].context.as_deref()
    }

    pub(crate) fn get_node_context_mut(&mut self, node: NodeId) -> Option<&mut C> {
        self.nodes[key(node)].context.as_deref_mut()
    }

    pub(crate) fn try_get_node_context_mut(&mut self, node: NodeId) -> Option<&mut C> {
        self.nodes.get_mut(key(node))?.context.as_deref_mut()
    }

    pub(crate) fn parent(&self, node: NodeId) -> Option<NodeId> {
        self.nodes[key(node)].parent.get()
    }

    /// How many children `node` has.
    pub(crate) fn children_len(&self, node: NodeId) -> usize {
        debug_assert!(!self.nodes[key(node)].detached_children);
        self.nodes[key(node)].children.len()
    }

    /// `node`'s children, in order.
    pub(crate) fn children(&self, node: NodeId) -> &[NodeId] {
        debug_assert!(!self.nodes[key(node)].detached_children);
        &self.nodes[key(node)].children
    }

    /// Appends `child` (detached) to `parent`'s children.
    pub(crate) fn add_child(&mut self, parent: NodeId, child: NodeId) {
        self.flush_detached(parent);
        let index = self.nodes[key(parent)].children.len();
        self.insert_child_at_index(parent, index, child);
    }

    /// Inserts `child` (detached) into `parent` at `index`.
    pub(crate) fn insert_child_at_index(&mut self, parent: NodeId, index: usize, child: NodeId) {
        self.flush_detached(parent);
        let was_through = self.baseline_nodes > 0 && self.through(parent);
        self.nodes[key(child)].parent = Link::to(parent);
        self.nodes[key(parent)].children.insert(index, child);
        if self.baseline_nodes > 0 {
            if was_through {
                self.sync_children_aligned(parent);
            } else {
                self.sync_aligned(child);
            }
        }
        self.mark_dirty(parent);
        self.mark_stale(child);
    }

    /// Replaces `old_child` at `index` in `parent` with detached `new_child`
    /// in place without shifting `parent`'s children vector.
    pub(crate) fn replace_child_at_index(
        &mut self,
        parent: NodeId,
        index: usize,
        old_child: NodeId,
        new_child: NodeId,
    ) {
        debug_assert!(!self.nodes[key(parent)].detached_children);
        debug_assert_eq!(self.nodes[key(parent)].children[index], old_child);
        let was_through = self.baseline_nodes > 0 && self.through(parent);
        self.nodes[key(old_child)].parent = Link::NONE;
        self.nodes[key(new_child)].parent = Link::to(parent);
        self.nodes[key(parent)].children[index] = new_child;
        if self.nodes[key(old_child)].aligned == Aligned::Baseline
            || (self.baseline_nodes > 0 && self.through(old_child))
        {
            self.sync_aligned(old_child);
        }
        if self.baseline_nodes > 0 {
            if was_through || self.through(parent) {
                self.sync_children_aligned(parent);
            } else {
                self.sync_aligned(new_child);
            }
        }
        self.mark_dirty(parent);
        self.mark_stale(new_child);
    }

    /// Replaces `parent`'s children with `children`, already the ones it
    /// has in another order plus detached ones joining it. One dirty mark
    /// covers the reorder; the children joining it are made stale as they
    /// are placed.
    pub(crate) fn replace_children(&mut self, parent: NodeId, children: &[NodeId]) {
        for &child in children {
            self.nodes[key(child)].parent = Link::to(parent);
        }
        let node = &mut self.nodes[key(parent)];
        node.detached_children = false;
        node.children.clear();
        node.children.extend_from_slice(children);
        // The children joining it were detached, aligned by their edges; and
        // a new child count can start or stop `parent` being laid out
        // through, which moves its children's layout parent. Syncing every
        // child covers both, as `insert_child_at_index` does one at a time.
        if self.baseline_nodes > 0 {
            self.sync_children_aligned(parent);
        }
        self.mark_dirty(parent);
    }

    /// Detaches `child` from `parent`.
    pub(crate) fn remove_child(&mut self, parent: NodeId, child: NodeId) {
        if self.nodes[key(parent)].detached_children {
            self.detach_child_deferred(parent, child);
            return;
        }
        // Once: a child is in its parent once. Check the tail first (reverse
        // removals pop in O(1)) and otherwise search from both ends.
        let children = &mut self.nodes[key(parent)].children;
        if children.last() == Some(&child) {
            children.pop();
        } else if let Some((at, _)) = super::position_from_ends(children, &child) {
            children.remove(at);
        }
        self.nodes[key(child)].parent = Link::NONE;
        if self.nodes[key(child)].aligned == Aligned::Baseline
            || (self.baseline_nodes > 0 && self.through(child))
        {
            self.sync_aligned(child);
        }
        if self.baseline_nodes > 0 && self.through(parent) {
            self.sync_children_aligned(parent);
        }
        self.mark_dirty(parent);
    }

    /// Detaches `child` from `parent` without shifting `parent`'s children
    /// vector yet: [`Self::flush_detached`] compacts all detached children in
    /// one linear pass before anything reads `parent`'s children.
    pub(crate) fn detach_child_deferred(&mut self, parent: NodeId, child: NodeId) {
        self.nodes[key(child)].parent = Link::NONE;
        if self.nodes[key(child)].aligned == Aligned::Baseline
            || (self.baseline_nodes > 0 && self.through(child))
        {
            self.sync_aligned(child);
        }
        let parent_node = &mut self.nodes[key(parent)];
        if !parent_node.detached_children {
            parent_node.detached_children = true;
            self.mark_dirty(parent);
        }
    }

    /// Compacts `parent`'s children vector after deferred detaches.
    pub(crate) fn flush_detached(&mut self, parent: NodeId) {
        if !self.nodes[key(parent)].detached_children {
            return;
        }
        self.nodes[key(parent)].detached_children = false;
        let link = Link::to(parent);
        let mut children = std::mem::take(&mut self.nodes[key(parent)].children);
        children.retain(|&c| self.nodes.get(key(c)).is_some_and(|n| n.parent == link));
        self.nodes[key(parent)].children = children;
        if self.baseline_nodes > 0 && self.through(parent) {
            self.sync_children_aligned(parent);
        }
        self.mark_dirty(parent);
    }

    /// Something in `node` changed (its children, what measures it):
    /// clears the cached layouts of `node` and of every node above it up to
    /// the root (never stopping at a node whose cache is already empty: see
    /// the module's docs), or up to the first boundary on the way, `node`
    /// included, which is queued to be laid out again on its own.
    pub(crate) fn mark_dirty(&mut self, node: NodeId) {
        self.mark_stale(node);
        let mut at = Some(node);
        while let Some(node) = at {
            self.nodes[key(node)].clear_cache();
            if self.is_boundary(node) {
                let n = &mut self.nodes[key(node)];
                if !n.queued {
                    n.queued = true;
                    self.dirty_boundaries.push(node);
                }
                return;
            }
            at = self.nodes[key(node)].parent.get();
        }
    }

    /// Sets `node`'s unrounded layout; a changed one makes it stale.
    pub(crate) fn set_unrounded(&mut self, node: NodeId, layout: Layout) {
        let n = &mut self.nodes[key(node)];
        if n.unrounded != layout {
            n.unrounded = layout;
            self.mark_stale(node);
        }
    }

    /// `node`'s frame, and those of the nodes above it, are to be emitted
    /// again: something about it changed. All the way up, never stopping at
    /// a stale node: one the core's walks do not reach (a view not made yet,
    /// a list's cell) stays stale under emitted ones.
    pub(crate) fn mark_stale(&mut self, node: NodeId) {
        let mut at = Some(node);
        while let Some(node) = at {
            let n = &mut self.nodes[key(node)];
            n.stale = true;
            at = n.parent.get();
        }
    }

    /// Whether nothing in `node`'s subtree changed since
    /// [`LayoutTree::emitted`] was last called on it.
    pub(crate) fn stale(&self, node: NodeId) -> bool {
        self.nodes[key(node)].stale
    }

    /// The core emitted `node`'s frame (and goes on to its children).
    pub(crate) fn emitted(&mut self, node: NodeId) {
        self.nodes[key(node)].stale = false;
    }

    /// Whether what changes inside `node` cannot change what its parent's
    /// layout takes from it, so that layout stands:
    ///
    /// - Out of flow (`position: absolute` / `fixed`) with definite size or
    ///   opposite insets on both axes and non-intrinsic min/max bounds.
    /// - In flow (`position: relative`, so it is a containing block for any
    ///   absolute descendants) in a flex container (`Display::Flex`), with no
    ///   `aspect_ratio` and no ancestor reading its baseline (`Aligned::Edges`),
    ///   where neither axis reads its descendants:
    ///   - Main axis: `flex_basis: auto` with definite `size` (or definite
    ///     `flex_basis`, such as `flex-1`'s `0`, when its parent has a definite
    ///     box), non-intrinsic `max_size`, and a non-content `min_size`
    ///     (definite length/percentage, scroll/hidden overflow, or unused
    ///     `auto` when `flex_shrink == 0`, `max_size: auto`, `flex_basis: auto`,
    ///     and definite `size`).
    ///   - Cross axis: definite `size`, or stretched (`align: stretch`/`normal`,
    ///     `size: auto`, non-auto cross margins) inside a single-line (`NoWrap`)
    ///     flex container with a definite box, plus non-intrinsic min/max bounds.
    ///
    /// Percentages, definite non-auto bases (`flex-1`), and stretched cross
    /// sizes require the parent (inductively up to a fixed-size ancestor or
    /// definite root) to have a definite box on both axes so it is never
    /// measured intrinsically (`ComputeSize`) from its children. What `node`
    /// gives back that its outer size does not fix (propagated overflow,
    /// baselines, margins) is checked after ([`LayoutTree::relayout_boundaries`]).
    pub(crate) fn is_boundary(&self, node: NodeId) -> bool {
        // A terminal's sizes follow content, explicit or not.
        if self.grid().is_some() {
            return false;
        }
        let n = &self.nodes[key(node)];
        if n.last.is_none() || n.aligned != Aligned::Edges || self.through(node) {
            return false;
        }
        // Roots are laid out by their own root pass, not as boundaries.
        if self.layout_parent(node).is_none() {
            return false;
        }
        self.has_definite_box(node, MAX_DEFINITE_DEPTH)
    }

    /// Whether `node`'s border-box size on both axes is completely determined
    /// without reading `node`'s descendants (and without an ancestor measuring
    /// `node`'s intrinsic size from its descendants).
    fn has_definite_box(&self, node: NodeId, depth: usize) -> bool {
        if depth == 0 {
            return false;
        }
        let n = &self.nodes[key(node)];
        let style = &n.style;
        let Some((input, _)) = &n.last else {
            return false;
        };
        if style.display == Display::None || style.aspect_ratio.is_some() {
            return false;
        }
        let Some(parent) = self.layout_parent(node) else {
            // Layout root (`ROOT`, `Screen`, `Modal`, `Overlay`, `Cell`, etc.):
            // definite on each axis when its own size is fixed points, or a
            // percentage against definite available space from its root layout.
            let def_w = matches!(input.available_space.width, AvailableSpace::Definite(_));
            let def_h = matches!(input.available_space.height, AvailableSpace::Definite(_));
            return is_definite_dim(style.size.width.into_raw(), def_w)
                && is_definite_dim(style.size.height.into_raw(), def_h)
                && is_non_intrinsic_bound(style.min_size.width.into_raw(), def_w)
                && is_non_intrinsic_bound(style.min_size.height.into_raw(), def_h)
                && is_non_intrinsic_bound(style.max_size.width.into_raw(), def_w)
                && is_non_intrinsic_bound(style.max_size.height.into_raw(), def_h);
        };
        // Out of flow (`position: absolute` or `fixed`): does not participate
        // in its containing block's intrinsic sizing.
        if style.position.is_out_of_flow() {
            return is_definite_oof(style);
        }
        // In flow: require `position: relative` so `node` is a containing block
        // for any `position: absolute` descendants (`position: static` would
        // trap dirty marks of absolute descendants laid out by an ancestor).
        if style.position != taffy::Position::Relative {
            return false;
        }
        let parent_style = &self.nodes[key(parent)].style;
        if parent_style.display != Display::Flex {
            return false;
        }
        // Fast path 1: fixed points both ways without walking ancestors.
        if is_definite_in_flex(style, parent_style, false) {
            return true;
        }
        // Fast path 2: cannot be definite even with a definite parent.
        if !is_definite_in_flex(style, parent_style, true) {
            return false;
        }
        self.has_definite_box(parent, depth - 1)
    }

    /// What measures the leaf `node` changed (its text, say): whether it
    /// measures with `measure` as it did for every input the layout asked of
    /// it since its cache was last cleared, so that every layout above it
    /// stands and nothing needs laying out again. When it does not, or it
    /// was asked too much to tell, the caller marks it dirty
    /// ([`LayoutTree::mark_dirty`]). A leaf never asked (new, or dirty
    /// already) measures as before: nothing was computed from it.
    /// Whether `node`'s size follows from its style alone both ways: fixed
    /// points, or a percentage of a parent sized in fixed points that way,
    /// without an ancestor reading its baseline. What it contains, such as
    /// its text, then never changes what its parent's layout takes from it.
    pub(crate) fn sized_by_style(&self, node: NodeId) -> bool {
        let n = &self.nodes[key(node)];
        let Some(parent) = n.parent.get() else {
            return false;
        };
        let parent = &self.nodes[key(parent)].style;
        let style = &n.style;
        let tag = |d: taffy::Dimension| d.into_raw().tag();
        let axis = |own: taffy::Dimension, of: taffy::Dimension| {
            tag(own) == taffy::CompactLength::LENGTH_TAG
                || (tag(own) == taffy::CompactLength::PERCENT_TAG
                    && tag(of) == taffy::CompactLength::LENGTH_TAG)
        };
        n.last.is_some()
            && style.display != Display::None
            && axis(style.size.width, parent.size.width)
            && axis(style.size.height, parent.size.height)
            && n.aligned == Aligned::Edges
    }

    /// Whether `node` has a recorded full layout and at least one recorded
    /// leaf measurement since its cache was last cleared.
    pub(crate) fn has_measured(&self, node: NodeId) -> bool {
        let n = &self.nodes[key(node)];
        n.last.is_some() && n.measured.as_ref().is_some_and(|m| !m.is_empty())
    }

    /// Whether an ancestor's baseline alignment can read `node`'s first
    /// baseline.
    pub(crate) fn aligned(&self, node: NodeId) -> Aligned {
        self.nodes[key(node)].aligned
    }

    pub(crate) fn measures_as_before<M>(&mut self, node: NodeId, mut measure: M) -> bool
    where
        M: FnMut(LayoutInput, NodeId, Option<&mut C>, &Style, Aligned) -> LayoutOutput,
    {
        let plain = self.grid().is_some();
        let n = &mut self.nodes[key(node)];
        let Some(measured) = &n.measured else {
            return false;
        };
        let aligned = if plain || n.context.is_none() {
            Aligned::Edges
        } else {
            n.aligned
        };
        let style = if plain { &self.plain } else { &n.style };
        measured.iter().all(|(input, output)| {
            let aligned = if input.run_mode == RunMode::PerformLayout {
                aligned
            } else {
                Aligned::Edges
            };
            let now = measure(*input, node, n.context.as_deref_mut(), style, aligned);
            answers_alike(output, &now, input, style)
        })
    }

    /// Whether `node` has no cached layout: it changed, or something in it
    /// did, since it was last laid out.
    pub(crate) fn dirty(&self, node: NodeId) -> bool {
        self.nodes[key(node)].cache.is_empty()
    }

    /// Calls `f` with each node under `root` (itself too) that has a
    /// context and whose cached layouts are gone: the leaves a layout of
    /// `root` is going to measure. A clean node's subtree is skipped, as
    /// the layout skips it.
    pub(crate) fn each_dirty_context(&self, root: NodeId, mut f: impl FnMut(NodeId, &C)) {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            let Some(n) = self.nodes.get(key(node)) else {
                continue;
            };
            if !n.cache.is_empty() {
                continue;
            }
            if let Some(cx) = n.context.as_deref() {
                f(node, cx);
            }
            stack.extend(n.children.iter().rev().copied());
        }
    }

    /// `node`'s layout as the algorithms computed it, relative to its
    /// parent, unrounded.
    pub(crate) fn unrounded_layout(&self, node: NodeId) -> &Layout {
        &self.nodes[key(node)].unrounded
    }

    /// The boundaries [`Self::relayout_boundaries`] is going to lay out.
    pub(crate) fn dirty_boundaries(&self) -> &[NodeId] {
        &self.dirty_boundaries
    }

    /// Lays out the boundaries a change inside made dirty, each with what
    /// its parent gave it last time; one whose parent-visible output stands
    /// ([`boundary_output_stands`]: size, baselines, margins, and any
    /// propagated scrollable overflow) updates its own `scrollable_overflow_rect`
    /// and leaves its parent's layout standing, another dirties its parent, as
    /// a change of its own would. Returns the tags of those laid out on their
    /// own: their subtrees' frames (and scroll content sizes) are new, nothing
    /// else's is.
    pub(crate) fn relayout_boundaries<M>(&mut self, measure: M) -> Vec<u32>
    where
        M: FnMut(LayoutInput, NodeId, Option<&mut C>, &Style, Aligned) -> LayoutOutput,
    {
        let mut relaid = Vec::new();
        if self.dirty_boundaries.is_empty() {
            return relaid;
        }
        let mut view = View {
            tree: self,
            measure,
            framed: false,
            nest: 0,
        };
        while let Some(node) = view.tree.dirty_boundaries.pop() {
            let n = &mut view.tree.nodes[key(node)];
            n.queued = false;
            let parent = n.parent.get();
            // Moved or restyled since: no longer one on its own.
            if !view.tree.is_boundary(node) {
                if let Some(parent) = parent {
                    view.tree.mark_dirty(parent);
                }
                continue;
            }
            let (input, before) = view.tree.nodes[key(node)].last.clone().expect("laid out");
            view.nest = view.nest_around(node);
            let after = view.compute_child_layout(node, input, None);
            if boundary_output_stands(&before, &after, &input, &view.tree.nodes[key(node)].style) {
                if view.tree.nodes[key(node)]
                    .unrounded
                    .scrollable_overflow_rect
                    != after.scrollable_overflow_rect
                {
                    view.tree.nodes[key(node)]
                        .unrounded
                        .scrollable_overflow_rect = after.scrollable_overflow_rect;
                    view.tree.mark_stale(node);
                }
                relaid.extend(view.tree.nodes[key(node)].tag);
            } else if let Some(parent) = parent {
                view.tree.mark_dirty(parent);
            }
        }
        relaid
    }

    /// The extent `node` would take along one axis (`vertical`, else
    /// horizontal) with its max size that way at `cap` instead of its own,
    /// in as much space as `cap` that way, the other way as its parent's
    /// last full layout gave it: a measuring
    /// pass, after which its style and cache are what they were and no
    /// layout has changed (what it measured in the nodes under it stays in
    /// their caches, answers for their own styles). `None` before it was
    /// laid out.
    pub(crate) fn extent_capped<M>(
        &mut self,
        node: NodeId,
        vertical: bool,
        cap: f32,
        measure: M,
    ) -> Option<f32>
    where
        M: FnMut(LayoutInput, NodeId, Option<&mut C>, &Style, Aligned) -> LayoutOutput,
    {
        let n = &mut self.nodes[key(node)];
        let (mut input, _) = n.last.clone()?;
        let mut style = Style::clone(&n.style);
        let max = taffy::LengthPercentageAuto::length(cap);
        // The space too: an absolutely placed box's parent gives it the
        // space clamped by its own max size, and an auto size never grows
        // past the space it is given.
        let space = AvailableSpace::Definite(cap);
        if vertical {
            style.max_size.height = max;
            input.known_dimensions.height = None;
            input.available_space.height = space;
            input.axis = RequestedAxis::Vertical;
        } else {
            style.max_size.width = max;
            input.known_dimensions.width = None;
            input.available_space.width = space;
            input.axis = RequestedAxis::Horizontal;
        }
        input.run_mode = RunMode::ComputeSize;
        input.sizing_mode = SizingMode::InherentSize;
        // Its own style, cache and recorded answers are put back: what is
        // computed with the other style is kept nowhere.
        let reads = std::mem::replace(&mut n.reads_parent, reads_parent(&style));
        let own = std::mem::replace(&mut n.style, Rc::new(style));
        let cache = std::mem::replace(&mut n.cache, LayoutCache::new());
        let measured = n.measured.take();
        let mut view = View {
            tree: self,
            measure,
            framed: false,
            nest: 0,
        };
        view.nest = view.nest_around(node);
        let output = view.compute_child_layout(node, input, None);
        let n = &mut self.nodes[key(node)];
        n.reads_parent = reads;
        n.style = own;
        n.cache = cache;
        n.measured = measured;
        Some(if vertical {
            output.size.height
        } else {
            output.size.width
        })
    }

    /// A detached copy of the subtree under `node`, to lay out at another
    /// size ([`Self::layout_copy`]) without touching the original's layouts
    /// or caches: the same styles (shared), holders laid out through as
    /// they are, and leaves measured with `copy` of their contexts. A node
    /// `leaf` gives a context for is copied as a leaf measured with it,
    /// without what is under it. Returns each original with its copy,
    /// `node` first, parents before their children. The copies have no
    /// tags: no walk of the core's reaches them, and they are freed with
    /// [`Self::remove_copy`].
    pub(crate) fn copy_subtree(
        &mut self,
        node: NodeId,
        mut copy: impl FnMut(&C) -> C,
        mut leaf: impl FnMut(NodeId) -> Option<C>,
    ) -> Vec<(NodeId, NodeId)> {
        let mut pairs: Vec<(NodeId, NodeId)> = Vec::new();
        // (original, the copy of its parent)
        let mut pending = vec![(node, None::<NodeId>)];
        while let Some((original, parent)) = pending.pop() {
            let n = &self.nodes[key(original)];
            let as_leaf = leaf(original);
            let is_leaf = as_leaf.is_some();
            let context = as_leaf.or_else(|| n.context.as_deref().map(&mut copy));
            let mut c = LayoutNode::new(n.style.clone(), context);
            c.role = n.role;
            c.holder = n.holder;
            c.unstyled = n.unstyled;
            c.boxed = n.boxed;
            c.aligned = n.aligned;
            // What its parent gave the root: its copy is laid out with it
            // ([`Self::layout_copy`]).
            if parent.is_none() {
                c.last = n.last.clone();
            }
            // Nothing above the copies reads what they answer.
            c.measured = None;
            if has_baseline(&c.style) {
                self.baseline_nodes += 1;
            }
            let children = n.children.len();
            let id = NodeId::from(self.nodes.insert(c));
            if let Some(parent) = parent {
                self.nodes[key(id)].parent = Link::to(parent);
                self.nodes[key(parent)].children.push(id);
            }
            pairs.push((original, id));
            if is_leaf {
                continue;
            }
            let n = &self.nodes[key(original)];
            // A child still waiting to be compacted away is not one.
            let link = Link::to(original);
            let start = pending.len();
            pending.extend(
                n.children
                    .iter()
                    .filter(|&&child| self.nodes.get(key(child)).is_some_and(|c| c.parent == link))
                    .map(|&child| (child, Some(id))),
            );
            debug_assert!(pending.len() - start <= children);
            // Popped in their order.
            pending[start..].reverse();
        }
        pairs
    }

    /// Lays out the copy `node` ([`Self::copy_subtree`]) at `size` (its
    /// border box), with what its original's parent gave it otherwise: its
    /// subtree's layouts are read with [`Self::unrounded_layout`].
    pub(crate) fn layout_copy<M>(&mut self, node: NodeId, size: Size<f32>, measure: M)
    where
        M: FnMut(LayoutInput, NodeId, Option<&mut C>, &Style, Aligned) -> LayoutOutput,
    {
        let parent_size = self.nodes[key(node)]
            .last
            .as_ref()
            .map_or(Size::NONE, |(input, _)| input.parent_size);
        let input = LayoutInput {
            run_mode: RunMode::PerformLayout,
            sizing_mode: SizingMode::InherentSize,
            axis: RequestedAxis::Both,
            known_dimensions: size.map(Some),
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size,
            available_space: size.map(AvailableSpace::Definite),
            vertical_margins_are_collapsible: taffy::Line::FALSE,
        };
        let mut view = View {
            tree: self,
            measure,
            framed: false,
            nest: 0,
        };
        view.compute_child_layout(node, input, None);
    }

    /// Frees the copies of [`Self::copy_subtree`].
    pub(crate) fn remove_copy(&mut self, pairs: &[(NodeId, NodeId)]) {
        // Parents first: a child's parent is gone, so removing it marks
        // nothing dirty.
        for &(_, copy) in pairs {
            self.remove(copy);
        }
    }

    /// Lays out the tree under `root` within `available`, measuring leaves
    /// with `measure` (`taffy::TaffyTree::compute_layout_with_measure`'s).
    pub(crate) fn compute_layout_with_measure<M>(
        &mut self,
        root: NodeId,
        available: Size<AvailableSpace>,
        measure: M,
    ) where
        M: FnMut(LayoutInput, NodeId, Option<&mut C>, &Style, Aligned) -> LayoutOutput,
    {
        let mut view = View {
            tree: self,
            measure,
            framed: false,
            // A window that fits its content, or a horizontal list's cell.
            nest: u8::from(available.width == AvailableSpace::MaxContent),
        };
        compute_root_layout(&mut view, root, available);
    }

    /// Lays out `root` within `available` at definite `width`, restoring its
    /// own `style` afterward so an auto-width root capped by `max-width` gives
    /// percentage-sized descendants a definite containing width.
    pub(crate) fn compute_layout_with_width<M>(
        &mut self,
        root: NodeId,
        width: f32,
        available: Size<AvailableSpace>,
        measure: M,
    ) where
        M: FnMut(LayoutInput, NodeId, Option<&mut C>, &Style, Aligned) -> LayoutOutput,
    {
        let n = &mut self.nodes[key(root)];
        let mut style = Style::clone(&n.style);
        style.size.width = taffy::Dimension::length(width);
        let reads = std::mem::replace(&mut n.reads_parent, reads_parent(&style));
        let own = std::mem::replace(&mut n.style, Rc::new(style));
        n.clear_cache();
        let mut view = View {
            tree: self,
            measure,
            framed: false,
            nest: 0,
        };
        compute_root_layout(&mut view, root, available);
        let n = &mut self.nodes[key(root)];
        n.reads_parent = reads;
        n.style = own;
        // Keep `cache.laid_out` so `dirty(root)` stays false, while dropping
        // the synthetic-width answers so later passes under `own` cannot hit
        // them.
        n.last = None;
        n.measured = None;
        n.cache.clear_measures();
    }
}

/// Taffy's flexbox, with a container's main size as CSS's shrink-to-fit
/// has it. In definite space Taffy adds up the items' flex bases, so an
/// item with `flex: 1` counts for nothing, however much content it holds:
/// a row sized by it ends up narrower than the width its items' heights
/// were measured at (#927), and a column inside a row that doesn't stretch
/// it ends up shorter than its items, which paint past it (#1614). The
/// container's main size is its max-content size, up to that space.
///
/// Nor does Taffy hold a base to the item's maximum there: a column around a
/// `maxHeight` came out taller than the row it is in had been measured with
/// (#7750). Where an item has one, the bases count up to the max-content
/// size, which does. There, Taffy takes the margins of an item that grows or
/// shrinks out of its maximum, and leaves out the basis of one that grows and
/// does not shrink, so a container with either is left as it was.
///
/// `around` is [`View::nest`] while `node`'s parent is laid out.
fn compute_flex_layout<C, M>(
    view: &mut View<'_, C, M>,
    node: NodeId,
    mut inputs: LayoutInput,
    around: u8,
) -> LayoutOutput
where
    M: FnMut(LayoutInput, NodeId, Option<&mut C>, &Style, Aligned) -> LayoutOutput,
{
    let n = view.node(node);
    let vertical = !is_row(n.style.flex_direction);
    // A container whose width comes from its content measures its items in
    // the space it was offered, where a percentage of that width is not
    // known yet: padding and margins count as nothing and `width: "50%"` as
    // the content's own. Laying the items out resolves them, so text wraps
    // to more lines and padding takes room, but the container kept the
    // height measured without them and the items paint past it. In the same
    // way, when an item that cannot narrow (a wide table, a scroll of code)
    // makes a column wider than the space, its other items are laid out at
    // the wider width, where text wraps to fewer lines, and leave a gap
    // below them (#4182). As in CSS, the width is worked out first and the
    // items are laid out again at it. Its parent asks for that width too, so
    // the answer comes from the cache.
    //
    // So are images in a column, at any width: one stretched to it is as
    // tall as its proportions make it there. The width comes from their
    // natural sizes then, not from a height they grow or shrink to.
    let images = if vertical && inputs.known_dimensions.width.is_none() {
        view.images_in(node)
    } else {
        Images::NONE
    };
    let image = images.natural();
    if inputs.axis == RequestedAxis::Horizontal {
        // An image or an `aspectRatio` that takes a percentage of the height
        // has its width from it.
        if image
            && !images.read_height()
            && n.style.aspect_ratio.is_none()
            && inputs.known_dimensions.height.take().is_some()
        {
            // The cache keys a layout by the space only where the size is
            // not known: this one must not depend on it.
            inputs.available_space.height = AvailableSpace::MaxContent;
        }
    } else if inputs.known_dimensions.width.is_none() {
        let own = n.style.size.width.into_raw();
        let known = inputs.parent_size.width.is_some();
        let mut reads_width = false;
        if !is_definite_dim(own, known) {
            let (reads, from_height) = view.items_read_width(node);
            reads_width = reads && view.nest.max(2) - 1 + view.widths_in(node).under() <= WIDTHS_IN;
            // While the parent works out its own width, a height measured
            // here comes back as the known one it asks the width for, and an
            // image, or an `aspectRatio`, has the width its height gives: a
            // percentage applied to its height would narrow the parent. The
            // parent's own layout resolves it, at a known width.
            if from_height {
                view.tree.nodes[key(node)].asks_parent = true;
                reads_width &= known;
            }
        }
        let space = inputs.available_space.width.into_option();
        // A column laid out without a width (a root) also settles it first
        // where an item takes its width from the height it is flexed to: the
        // column is as wide as the item is before flexing
        // (`View::ratio_cross_size`).
        let follows = vertical
            && inputs.run_mode == RunMode::PerformLayout
            && view
                .child_ids(node)
                .any(|child| view.ratio_container(child).is_some());
        let settles = image || follows;
        if reads_width || settles || (vertical && space.is_some()) {
            let width = LayoutInput {
                run_mode: RunMode::ComputeSize,
                axis: RequestedAxis::Horizontal,
                ..inputs
            };
            // As the parent asks for it.
            let nest = std::mem::replace(&mut view.nest, around);
            let width = view.compute_child_layout(node, width, None).size.width;
            view.nest = nest;
            if reads_width {
                inputs.known_dimensions.width = Some(width);
                inputs.known_dimensions_are_definite.width = true;
            } else if settles || space.is_some_and(|space| width > space) {
                inputs.known_dimensions.width = Some(width);
            }
        }
    }
    let n = view.node(node);
    let (known, available) = if vertical {
        (
            inputs.known_dimensions.height,
            inputs.available_space.height,
        )
    } else {
        (inputs.known_dimensions.width, inputs.available_space.width)
    };
    let (mut grows, mut limited, mut understated) = (false, false, false);
    if known.is_none()
        && matches!(available, AvailableSpace::Definite(_))
        && n.style.flex_wrap == FlexWrap::NoWrap
    {
        for child in view.child_ids(node) {
            let style = &view.node(child).style;
            grows |= style.flex_grow > 0.0;
            if style.display == Display::None || style.position.is_out_of_flow() {
                continue;
            }
            let basis = style.flex_basis;
            understated |= style.flex_grow > 0.0
                && style.flex_shrink == 0.0
                && !basis.is_auto()
                && basis != Dimension::length(0.0);
            let (max, margin) = (style.max_size, style.margin);
            let (main, cross, margins) = if vertical {
                (max.height, max.width, [margin.top, margin.bottom])
            } else {
                (max.width, max.height, [margin.left, margin.right])
            };
            // An `aspectRatio` carries a maximum over to the other side.
            if !main.is_auto() || (style.aspect_ratio.is_some() && !cross.is_auto()) {
                limited = true;
                understated |= (style.flex_grow > 0.0 || style.flex_shrink > 0.0)
                    && margins
                        .iter()
                        .any(|m| !m.is_auto() && *m != LengthPercentageAuto::length(0.0));
            }
        }
        limited &= !understated;
    }
    if let AvailableSpace::Definite(space) = available
        && (grows || limited)
    {
        let measuring = LayoutInput {
            run_mode: RunMode::ComputeSize,
            axis: if vertical {
                RequestedAxis::Vertical
            } else {
                RequestedAxis::Horizontal
            },
            ..inputs
        };
        let main = |size: Size<f32>| if vertical { size.height } else { size.width };
        let mut content_space = inputs.available_space;
        if vertical {
            content_space.height = AvailableSpace::MaxContent;
        } else {
            content_space.width = AvailableSpace::MaxContent;
        }
        let content = main(
            compute_flexbox_layout(
                view,
                node,
                LayoutInput {
                    available_space: content_space,
                    ..measuring
                },
            )
            .size,
        );
        // The bases count where they come to more than the content, or the
        // content to more than the space.
        let size = if limited && content <= space {
            content
        } else {
            let bases = main(compute_flexbox_layout(view, node, measuring).size);
            let bases = if limited { bases.min(content) } else { bases };
            bases.max(content.min(space))
        };
        let size = Some(size);
        if vertical {
            inputs.known_dimensions.height = size;
            // Percentages have nothing to be of in a height the content gives.
            inputs.known_dimensions_are_definite.height = grows;
        } else {
            inputs.known_dimensions.width = size;
            inputs.known_dimensions_are_definite.width = true;
        }
    }
    compute_flexbox_layout(view, node, inputs)
}

/// How many boxes inside each other may be laid out at a width worked out
/// first (`compute_flex_layout`). Each lays the ones in it out at a width of
/// its own, so the layouts would multiply with every level (a thread of
/// replies). Where more are inside each other, around a box and in it, none
/// of them is: they cost what they do without this, and a percentage of
/// their width counts for nothing in their height.
const WIDTHS_IN: u8 = 3;

/// How many boxes that take a percentage of the width are inside each other
/// around an image where its natural size gives them theirs, the innermost
/// ones. Each lays out what is in it at widths of its own, so with no limit
/// the layouts multiply with every level: a box with this many in it is laid
/// out as if no image was there.
const IMAGE_WIDTHS: u8 = 3;

/// What the images in a node do to its width ([`View::images_in`]), in one
/// byte of the node: two flags and, up to [`IMAGE_WIDTHS`], how many boxes
/// that take a percentage of the width are inside each other around one.
#[derive(Clone, Copy)]
pub(super) struct Images(NonZeroU8);

impl Images {
    const NONE: Self = Self(NonZeroU8::MIN);

    fn new(natural: bool, read_height: bool) -> Self {
        Self(Self::NONE.0 | (u8::from(natural) << 1) | (u8::from(read_height) << 2))
    }

    fn widths(self) -> u8 {
        self.0.get() >> 3
    }

    /// These and `other`, next to each other.
    fn with(self, other: Self) -> Self {
        let widths = self.widths().max(other.widths());
        let flags = (self.0 | other.0).get() & 6;
        Self(Self::NONE.0 | flags | (widths << 3))
    }

    /// These, in a box that takes a percentage of the width.
    fn nested(self) -> Self {
        let widths = (self.widths() + 1).min(IMAGE_WIDTHS);
        self.with(Self(Self::NONE.0 | (widths << 3)))
    }

    /// Whether one gives it its natural size: not one whose `width` or
    /// `height` is a percentage. Applied to the width it gives the boxes
    /// around it, that would narrow them again.
    fn natural(self) -> bool {
        self.0.get() & 2 != 0 && self.widths() < IMAGE_WIDTHS
    }

    /// Whether one, or a box with an `aspectRatio`, takes a percentage of
    /// its parent's height, and its width from it.
    fn read_height(self) -> bool {
        self.0.get() & 4 != 0
    }
}

/// Whether a node styled `style` reads its parent's width and its parent's
/// height: a percentage (or `calc`) in its size, minimum or maximum size
/// that way, and for the width in its padding, border or margins, which
/// resolve against the parent's width. Nothing else in a node's own layout
/// reads its parent's size: what it holds is laid out in its own, and where
/// it goes, its own inset included, its parent works out.
fn reads_parent(style: &Style) -> Size<bool> {
    use taffy::CompactLength;
    let reads =
        |v: CompactLength| !matches!(v.tag(), CompactLength::LENGTH_TAG | CompactLength::AUTO_TAG);
    let sides =
        |r: taffy::Rect<CompactLength>| [r.left, r.right, r.top, r.bottom].into_iter().any(reads);
    Size {
        width: reads(style.size.width.into_raw())
            || reads(style.min_size.width.into_raw())
            || reads(style.max_size.width.into_raw())
            || sides(style.padding.map(|v| v.into_raw()))
            || sides(style.border.map(|v| v.into_raw()))
            || sides(style.margin.map(|v| v.into_raw())),
        height: reads(style.size.height.into_raw())
            || reads(style.min_size.height.into_raw())
            || reads(style.max_size.height.into_raw()),
    }
}

/// Whether a leaf that answered `was` to `input` and now answers `now`
/// leaves every layout computed from that answer standing: the same
/// answer, or one whose scrollable overflow alone changed, inside its
/// border box both times (a text's lines narrower or wider within the
/// width it is given). A box adds its overflow to its parent's only where
/// the overflow leaves the box (`compute_scrollable_overflow_contribution`
/// in Taffy), and a leaf's own overflow is read only by a scroll view's
/// extent, which no leaf has.
fn answers_alike(
    was: &LayoutOutput,
    now: &LayoutOutput,
    input: &LayoutInput,
    style: &Style,
) -> bool {
    if was == now {
        return true;
    }
    let mut same = now.clone();
    same.scrollable_overflow_rect = was.scrollable_overflow_rect;
    if same != *was {
        return false;
    }
    use taffy::ResolveOrZero as _;
    let border = style
        .border
        .resolve_or_zero(input.parent_size.width, |_, _| 0.0);
    let size = now.size;
    let inside = |o: taffy::ScrollableOverflow| {
        o.left() + border.left >= 0.0
            && o.top() + border.top >= 0.0
            && o.right() + border.left <= size.width
            && o.bottom() + border.top <= size.height
    };
    inside(was.scrollable_overflow_rect) && inside(now.scrollable_overflow_rect)
}

/// Whether an item styled `style` in a container styled `parent` has the same
/// size whatever is in either.
fn fixed(style: &Style, parent: &Style) -> bool {
    style.position.is_out_of_flow()
        || parent.display == Display::Flex && is_definite_in_flex(style, parent, false)
}

/// Whether an item styled `style` can be as wide as its content in a
/// container styled `parent` that is not.
fn hugs(style: &Style, parent: &Style) -> bool {
    if !style.size.width.is_auto() {
        return false;
    }
    if style.position.is_out_of_flow() {
        return true;
    }
    if parent.display != Display::Flex {
        return false;
    }
    if is_row(parent.flex_direction) {
        return style.flex_grow == 0.0 || is_auto(style.flex_basis.into_raw());
    }
    let align = style.align_self.unwrap_or(parent.align_items);
    align.keyword() != taffy::AlignItemsKeyword::Stretch
}

/// Maximum ancestor hops [`LayoutTree::has_definite_box`] walks when resolving
/// percentage, `flex-1` or stretched sizes against definite ancestors.
const MAX_DEFINITE_DEPTH: usize = 64;

fn is_length(v: taffy::CompactLength) -> bool {
    v.tag() == taffy::CompactLength::LENGTH_TAG
}

fn is_percent(v: taffy::CompactLength) -> bool {
    v.tag() == taffy::CompactLength::PERCENT_TAG
}

fn is_auto(v: taffy::CompactLength) -> bool {
    v.tag() == taffy::CompactLength::AUTO_TAG
}

fn is_definite_dim(v: taffy::CompactLength, parent_definite: bool) -> bool {
    is_length(v) || (is_percent(v) && parent_definite)
}

fn is_non_intrinsic_bound(v: taffy::CompactLength, parent_definite: bool) -> bool {
    is_auto(v) || is_definite_dim(v, parent_definite)
}

fn is_stretch(align: taffy::AlignItems) -> bool {
    matches!(
        align.keyword(),
        taffy::AlignItemsKeyword::Stretch | taffy::AlignItemsKeyword::Normal
    )
}

/// Whether an out-of-flow node (`position: absolute` or `fixed`) has a
/// definite border-box size on both axes against its containing block.
fn is_definite_oof(style: &Style) -> bool {
    let w = style.size.width.into_raw();
    let h = style.size.height.into_raw();
    let x_def = is_definite_dim(w, true)
        || (is_auto(w)
            && is_definite_dim(style.inset.left.into_raw(), true)
            && is_definite_dim(style.inset.right.into_raw(), true));
    let y_def = is_definite_dim(h, true)
        || (is_auto(h)
            && is_definite_dim(style.inset.top.into_raw(), true)
            && is_definite_dim(style.inset.bottom.into_raw(), true));
    x_def
        && y_def
        && is_non_intrinsic_bound(style.min_size.width.into_raw(), true)
        && is_non_intrinsic_bound(style.min_size.height.into_raw(), true)
        && is_non_intrinsic_bound(style.max_size.width.into_raw(), true)
        && is_non_intrinsic_bound(style.max_size.height.into_raw(), true)
}

/// Whether an in-flow flex item styled `style` inside a flex container styled
/// `parent` has its size and flex contributions on both axes determined without
/// reading its descendants, given whether `parent` has a definite box on both
/// axes (`parent_definite`).
fn is_definite_in_flex(style: &Style, parent: &Style, parent_definite: bool) -> bool {
    let vertical = matches!(
        parent.flex_direction,
        FlexDirection::Column | FlexDirection::ColumnReverse
    );
    let (size_main, size_cross) = if vertical {
        (style.size.height.into_raw(), style.size.width.into_raw())
    } else {
        (style.size.width.into_raw(), style.size.height.into_raw())
    };
    let (min_main, min_cross) = if vertical {
        (
            style.min_size.height.into_raw(),
            style.min_size.width.into_raw(),
        )
    } else {
        (
            style.min_size.width.into_raw(),
            style.min_size.height.into_raw(),
        )
    };
    let (max_main, max_cross) = if vertical {
        (
            style.max_size.height.into_raw(),
            style.max_size.width.into_raw(),
        )
    } else {
        (
            style.max_size.width.into_raw(),
            style.max_size.height.into_raw(),
        )
    };
    let overflow_main = if vertical {
        style.overflow.y
    } else {
        style.overflow.x
    };
    let basis = style.flex_basis.into_raw();

    // Main axis: flex base size, min-size (CSS Flexbox §4.5 automatic minimum
    // size), and max-size must not read the item's descendants.
    let basis_ok = if is_auto(basis) {
        is_definite_dim(size_main, parent_definite)
    } else {
        // A non-auto basis (e.g. `flex-1`'s `0` or a percentage basis) is safe
        // when the parent's own box is definite, so the parent is never
        // measured under `MaxContent`/`MinContent` where `flex-grow`/`shrink`
        // would inspect content sizes.
        parent_definite && is_definite_dim(basis, true)
    };
    if !basis_ok || !is_non_intrinsic_bound(max_main, parent_definite) {
        return false;
    }
    let min_main_explicit = is_definite_dim(min_main, parent_definite)
        || (is_auto(min_main)
            && matches!(
                overflow_main,
                taffy::Overflow::Hidden | taffy::Overflow::Scroll
            ));
    // Under CSS Flexbox §4.5, automatic minimum size is capped at the specified
    // main size (`flex_basis: auto` + definite `size_main`), so it cannot clamp
    // an item that neither shrinks nor has a `max-size` below that size.
    let min_main_unused = is_auto(min_main)
        && style.flex_shrink == 0.0
        && is_auto(max_main)
        && is_auto(basis)
        && is_definite_dim(size_main, parent_definite);
    if !(min_main_explicit || min_main_unused) {
        return false;
    }

    // Cross axis: definite length/percentage, or stretched in a single-line
    // flex container with a definite cross size and non-auto cross margins.
    if !is_non_intrinsic_bound(min_cross, parent_definite)
        || !is_non_intrinsic_bound(max_cross, parent_definite)
    {
        return false;
    }
    if is_definite_dim(size_cross, parent_definite) {
        return true;
    }
    let cross_margins_fixed = if vertical {
        !is_auto(style.margin.left.into_raw()) && !is_auto(style.margin.right.into_raw())
    } else {
        !is_auto(style.margin.top.into_raw()) && !is_auto(style.margin.bottom.into_raw())
    };
    parent_definite
        && parent.flex_wrap == FlexWrap::NoWrap
        && is_auto(size_cross)
        && is_stretch(style.align_self.unwrap_or(parent.align_items))
        && cross_margins_fixed
}

/// Whether a boundary that gave `was` to its parent's last full layout and now
/// gives `now` leaves its parent's layout standing: every field its parent reads
/// matches, and on each axis where its overflow propagates (`Overflow::Visible`),
/// its scrollable overflow either did not change or stayed inside its border box
/// both times.
fn boundary_output_stands(
    was: &LayoutOutput,
    now: &LayoutOutput,
    input: &LayoutInput,
    style: &Style,
) -> bool {
    if was == now {
        return true;
    }
    let mut same = now.clone();
    same.scrollable_overflow_rect = was.scrollable_overflow_rect;
    if same != *was {
        return false;
    }
    let was_o = was.scrollable_overflow_rect;
    let now_o = now.scrollable_overflow_rect;
    if was_o.is_reversed() != now_o.is_reversed() {
        return false;
    }
    use taffy::ResolveOrZero as _;
    let border = style
        .border
        .resolve_or_zero(input.parent_size.width, |_, _| 0.0);
    let size = now.size;
    let x_stands = style.overflow.x != taffy::Overflow::Visible
        || (was_o.left() == now_o.left() && was_o.right() == now_o.right())
        || (was_o.left() + border.left >= 0.0
            && was_o.right() + border.left <= size.width
            && now_o.left() + border.left >= 0.0
            && now_o.right() + border.left <= size.width);
    let y_stands = style.overflow.y != taffy::Overflow::Visible
        || (was_o.top() == now_o.top() && was_o.bottom() == now_o.bottom())
        || (was_o.top() + border.top >= 0.0
            && was_o.bottom() + border.top <= size.height
            && now_o.top() + border.top >= 0.0
            && now_o.bottom() + border.top <= size.height);
    x_stands && y_stands
}

/// Whether `style` is a view's that nothing styles: React Native's
/// defaults ([`crate::style::unstyled_layout`]), in either direction.
fn unstyled(style: &Style) -> bool {
    let mut plain = crate::style::unstyled_layout();
    plain.direction = style.direction;
    *style == plain
}

fn is_baseline(align: taffy::AlignItems) -> bool {
    align.keyword() == taffy::AlignItemsKeyword::Baseline
}

fn has_baseline(style: &Style) -> bool {
    is_baseline(style.align_items) || style.align_self.is_some_and(is_baseline)
}

fn aligns_items_by_baseline(style: &Style) -> bool {
    match style.display {
        Display::Flex => matches!(
            style.flex_direction,
            FlexDirection::Row | FlexDirection::RowReverse
        ),
        Display::Grid => true,
        _ => false,
    }
}

/// How a leaf is aligned in its layout context, which its measure is told:
/// only a leaf whose first baseline can be read by an ancestor's baseline
/// alignment gives its layout a baseline (a text's first line's), which
/// would be work wasted on any other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Aligned {
    /// By its baseline (`align-items: baseline`, `align-self: baseline`, on
    /// itself or an ancestor whose baseline comes from it).
    Baseline,
    /// By its edges or center: every other alignment.
    Edges,
}

/// The tree being laid out, with what measures its leaves: what Taffy's
/// algorithms run over.
struct View<'t, C, M> {
    tree: &'t mut LayoutTree<C>,
    measure: M,
    /// In a terminal, whether the nodes being laid out are inside a
    /// bordered box (`terminal_layout::Tree::framed`).
    framed: bool,
    /// While a node is laid out, 0 where its own width does not come from
    /// its content; else one more than how many boxes with items that read
    /// their width are inside each other around those items, the node
    /// included ([`Self::nest_in`]).
    nest: u8,
}

impl<C, M> View<'_, C, M>
where
    M: FnMut(LayoutInput, NodeId, Option<&mut C>, &Style, Aligned) -> LayoutOutput,
{
    fn node(&self, node: NodeId) -> &LayoutNode<C> {
        &self.tree.nodes[key(node)]
    }

    /// A column whose width comes from its content asks a stretched item for
    /// its height in all of the space offered. An image's height follows its
    /// width and gives the column its width back, so the image and the boxes
    /// around it filled that space. As in CSS, an item with an image in it
    /// is asked at the width its content gives it, here within that space.
    fn fit_image(&mut self, node: NodeId, mut inputs: LayoutInput) -> LayoutInput {
        let Some(space) = inputs.known_dimensions.width else {
            return inputs;
        };
        if inputs.run_mode == RunMode::ComputeSize
            && inputs.axis == RequestedAxis::Vertical
            && inputs.known_dimensions.height.is_none()
            && inputs.parent_size.width.is_none()
            && self.images_in(node).natural()
            && self.tree.layout_parent(node).is_some_and(|parent| {
                let style = &self.node(parent).style;
                style.display == Display::Flex
                    && !is_row(style.flex_direction)
                    && self.images_in(parent).natural()
            })
        {
            let mut content = inputs;
            content.known_dimensions.width = None;
            content.axis = RequestedAxis::Horizontal;
            let width = self.compute_child_layout(node, content, None).size.width;
            inputs.known_dimensions.width = Some(width.min(space));
        }
        inputs
    }

    /// The images `node`'s width may come from: itself, or those in it with
    /// no width in points on the way.
    fn images_in(&self, node: NodeId) -> Images {
        let n = self.node(node);
        let size = n.style.size;
        if self.tree.grid().is_some()
            || n.style.display == Display::None
            || size.width.into_raw().tag() == taffy::CompactLength::LENGTH_TAG
        {
            return Images::NONE;
        }
        if let Some(images) = n.cache.images.get() {
            return images;
        }
        let images = if n.context.as_deref().is_some_and(self.tree.replaced) {
            let percent = is_percent(size.width.into_raw()) || is_percent(size.height.into_raw());
            Images::new(!percent, n.reads_parent.height)
        } else {
            let ratio = n.style.aspect_ratio.is_some() && n.reads_parent.height;
            let mut images = Images::new(false, ratio);
            for child in self.child_ids(node) {
                let c = self.node(child);
                if !c.style.position.is_out_of_flow() {
                    let inner = self.images_in(child);
                    let nests = c.reads_parent.width && c.context.is_none() && inner.natural();
                    images = images.with(if nests { inner.nested() } else { inner });
                    // A box that takes a percentage of the height gives it to
                    // the image in it, and has its width from there.
                    let from_height = inner.natural() && c.reads_parent.height;
                    images = images.with(Images::new(false, from_height));
                }
            }
            images
        };
        n.cache.images.set(Some(images));
        images
    }

    /// Measures the leaf `node` with `inputs` (with no style of its own
    /// when `plain`: a terminal's), recording the answer
    /// ([`LayoutNode::measured`]).
    fn measure_leaf(&mut self, node: NodeId, inputs: LayoutInput, plain: bool) -> LayoutOutput {
        let tree = &mut *self.tree;
        let n = &mut tree.nodes[key(node)];
        let aligned = if plain || inputs.run_mode != RunMode::PerformLayout || n.context.is_none() {
            Aligned::Edges
        } else {
            n.aligned
        };
        let style = if plain { &tree.plain } else { &n.style };
        let output = (self.measure)(inputs, node, n.context.as_deref_mut(), style, aligned);
        if let Some(measured) = &mut n.measured
            && !measured.iter().any(|(asked, _)| *asked == inputs)
        {
            if measured.len() < MEASURED {
                // A layout asks most leaves twice (a measuring pass, then
                // the final one): room for that, then for one more at a
                // time, not the four a growing `Vec` starts with.
                measured.reserve_exact(if measured.is_empty() { 2 } else { 1 });
                measured.push((inputs, output.clone()));
            } else {
                n.measured = None;
            }
        }
        output
    }

    /// What `node`'s layouts are cached by for `input`: what it reads of its
    /// parent's size only (a terminal's layout reads all of it). It is laid
    /// out with all of it.
    fn keyed(&self, node: NodeId, mut input: LayoutInput) -> LayoutInput {
        if self.tree.grid().is_none() {
            let n = self.node(node);
            let reads = n.reads_parent;
            if !reads.width {
                let known = n.asks_parent && input.parent_size.width.is_some();
                input.parent_size.width = known.then_some(0.0);
            }
            if !reads.height {
                input.parent_size.height = None;
            }
        }
        input
    }

    /// The items in `node` that read the width of the box they are in, the
    /// boxes inside each other counted up to [`WIDTHS_IN`]. What is in a
    /// node of a fixed size does not count ([`fixed`]): a change in there
    /// leaves the caches above it, and so this count. A node that is a
    /// relayout boundary only in a parent of a definite size (`flex: 1`)
    /// counts: the count matters for boxes sized by their content.
    fn widths_in(&self, node: NodeId) -> Widths {
        if let Some(found) = self.node(node).cache.widths_in.get() {
            return found;
        }
        let mut under = 0;
        for child in self.child_ids(node) {
            if !fixed(&self.node(child).style, &self.node(node).style) {
                let inner = self.widths_in(child);
                under = under.max(inner.under() + u8::from(inner.own()));
            }
        }
        let widths = Widths::new(self.items_read_width(node).0, under.min(WIDTHS_IN));
        self.node(node).cache.widths_in.set(Some(widths));
        widths
    }

    /// [`Self::nest`] while `node` is laid out, `around` being what it is
    /// while its parent is.
    fn nest_in(&self, node: NodeId, around: u8) -> u8 {
        let style = &self.node(node).style;
        let (around, hugs) = match self.tree.layout_parent(node) {
            Some(parent) => {
                let parent = &self.node(parent).style;
                // Laid out as if nothing was around it.
                let around = if fixed(style, parent) { 0 } else { around };
                (around, hugs(style, parent))
            }
            None => (around, false),
        };
        if around == 0 && !hugs || is_length(style.size.width.into_raw()) {
            return 0;
        }
        (around.max(1) + u8::from(self.widths_in(node).own())).min(WIDTHS_IN + 2)
    }

    /// [`Self::nest`] while the parent of `node` is laid out.
    fn nest_around(&self, node: NodeId) -> u8 {
        let parent = self.tree.layout_parent(node);
        parent.map_or(0, |parent| self.nest_in(parent, self.nest_around(parent)))
    }

    /// The part of [`Self::nest`] that `node`'s layouts are cached by: it
    /// changes nothing where no item reads the width of its box.
    fn keyed_nest(&self, node: NodeId) -> u8 {
        if self.nest == 0 {
            return 0;
        }
        let widths = self.widths_in(node);
        if widths.own() || widths.under() > 0 {
            self.nest
        } else {
            0
        }
    }

    /// Whether an item of `node` reads its width, and whether one that does
    /// has its width from its height: an image, or in a row what an
    /// `aspectRatio` sizes. In a row an item's `flexBasis` and the gap
    /// between two of them are widths too.
    fn items_read_width(&self, node: NodeId) -> (bool, bool) {
        let n = self.node(node);
        let row = is_row(n.style.flex_direction);
        let mut reads = row && is_percent(n.style.gap.width.into_raw());
        for child in self.child_ids(node) {
            let n = self.node(child);
            if !n.style.position.is_out_of_flow()
                && (n.reads_parent.width || row && is_percent(n.style.flex_basis.into_raw()))
            {
                reads = true;
                if n.context.as_deref().is_some_and(self.tree.replaced)
                    || row && self.ratio_container(child).is_some()
                {
                    return (true, true);
                }
            }
        }
        (reads, false)
    }

    /// The flex container `node` is an item of, where the item's
    /// `aspectRatio` gives its cross size: `width` and `height` do not.
    fn ratio_container(&self, node: NodeId) -> Option<&Style> {
        let style = &self.node(node).style;
        style.aspect_ratio.filter(|r| *r > 0.0)?;
        if style.display == Display::None
            || style.position.is_out_of_flow()
            || self.tree.grid().is_some()
        {
            return None;
        }
        let parent = &self.node(self.tree.layout_parent(node)?).style;
        let cross = if is_row(parent.flex_direction) {
            style.size.height
        } else {
            style.size.width
        };
        (parent.display == Display::Flex && cross.is_auto() && flexing_sets_ratio(style, parent))
            .then_some(parent)
    }

    /// The cross size a flex container asks of `node`, its item, when the
    /// item's `aspectRatio` gives it: from the main size flexing gave the
    /// item (`flex: 1` in a row is as tall as it grew wide), as CSS does.
    /// Taffy asks for the size of the content there, so a box without any
    /// had no height. With it, the input to measure the content with where
    /// that may make it larger ([`Self::content_enlarges`]).
    ///
    /// A column whose own width comes from its items is measured first, and
    /// CSS measures them as they are before flexing: by the ratio of the
    /// `height` in their style, or else by their content.
    ///
    /// Asked again each time and not cached: it depends on the direction of
    /// the container, which the inputs do not tell.
    fn ratio_cross_size(
        &self,
        node: NodeId,
        inputs: &LayoutInput,
    ) -> Option<(Size<f32>, Option<LayoutInput>)> {
        let style = &self.node(node).style;
        let ratio = style.aspect_ratio?;
        if inputs.run_mode != RunMode::ComputeSize || inputs.sizing_mode != SizingMode::ContentSize
        {
            return None;
        }
        let row = match (inputs.known_dimensions, inputs.axis) {
            (
                Size {
                    width: Some(_),
                    height: None,
                },
                RequestedAxis::Vertical,
            ) => true,
            (
                Size {
                    width: None,
                    height: Some(_),
                },
                RequestedAxis::Horizontal,
            ) => false,
            _ => return None,
        };
        if is_row(self.ratio_container(node)?.flex_direction) != row {
            return None;
        }
        let parent = inputs.parent_size;
        let none = |_, _| 0.0;
        let insets = (style.padding.resolve_or_zero(parent.width, none)
            + style.border.resolve_or_zero(parent.width, none))
        .sum_axes();
        // The ratio is of the box `width` and `height` size.
        let edges = match style.box_sizing {
            BoxSizing::BorderBox => Size::ZERO,
            BoxSizing::ContentBox => insets,
        };
        let enlarged = self.content_enlarges(node, row).then_some(*inputs);
        if let Some(width) = inputs.known_dimensions.width {
            let height = (width - edges.width).max(0.0) / ratio + edges.height;
            return Some((Size { width, height }, enlarged));
        }
        let flexed = inputs.known_dimensions.height?;
        let wide = |height: f32| Size {
            width: (height - edges.height).max(0.0) * ratio + edges.width,
            height: flexed,
        };
        if parent.width.is_some() {
            return Some((wide(flexed), enlarged));
        }
        let resolve = |v: LengthPercentageAuto| v.maybe_resolve(parent.height, none);
        if let Some(height) = style.size.height.maybe_resolve(parent.height, none) {
            let height = height.maybe_clamp(
                resolve(style.min_size.height),
                resolve(style.max_size.height),
            );
            return Some((wide((height + edges.height).max(insets.height)), enlarged));
        }
        let mut content = *inputs;
        content.known_dimensions.height = None;
        Some((wide(insets.height), Some(content)))
    }

    /// Whether content larger than the cross size `node`'s `aspectRatio`
    /// gives makes it larger, in a row or a column: CSS's automatic minimum
    /// size, where `minHeight` (in a row) is written `auto`. An image and a
    /// box that clips have none. Nor is there one to measure where a child
    /// takes its size from the one the ratio gives: a percentage of it, or
    /// a share (`flex: 1`).
    fn content_enlarges(&self, node: NodeId, row: bool) -> bool {
        let replaced = |n: &LayoutNode<C>| n.context.as_deref().is_some_and(self.tree.replaced);
        let percent = |v: Dimension| v.into_raw().tag() == CompactLength::PERCENT_TAG;
        let n = self.node(node);
        let min = if row {
            n.style.min_size.height
        } else {
            n.style.min_size.width
        };
        let column = n.style.display == Display::Flex && !is_row(n.style.flex_direction);
        min.is_auto()
            && n.style.overflow.x == Overflow::Visible
            && n.style.overflow.y == Overflow::Visible
            && !replaced(n)
            && !self.child_ids(node).any(|child| {
                let child = self.node(child);
                !child.style.position.is_out_of_flow()
                    && if row {
                        percent(child.style.size.height)
                            || (column
                                && !child.style.flex_basis.is_auto()
                                && (child.style.flex_grow > 0.0 || percent(child.style.flex_basis)))
                    } else {
                        // A percentage width still leaves a box its content's
                        // minimum, and an image none.
                        replaced(child) && percent(child.style.size.width)
                    }
            })
    }

    /// The final layout of an item as tall as its `aspectRatio` makes it in
    /// a row: percentage heights in it are of that height, as in CSS. Taffy
    /// takes a height it asked the item for as one its content gave, which
    /// percentages have nothing to be of. (A width is always one they are
    /// of.)
    fn ratio_definite(&self, node: NodeId, mut inputs: LayoutInput) -> LayoutInput {
        if inputs.run_mode == RunMode::PerformLayout
            && !inputs.known_dimensions_are_definite.height
            && self
                .ratio_container(node)
                .is_some_and(|parent| is_row(parent.flex_direction))
        {
            inputs.known_dimensions_are_definite.height = true;
        }
        inputs
    }

    /// What both `compute_child_layout` and `compute_block_child_layout`
    /// run (`TaffyView::compute_child_layout`).
    fn compute_child_layout(
        &mut self,
        node: NodeId,
        inputs: LayoutInput,
        block: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        // An ancestor is `display: none`: hidden whatever its own display.
        if inputs.run_mode == RunMode::PerformHiddenLayout {
            self.tree.nodes[key(node)].last = None;
            return compute_hidden_layout(self, node);
        }
        let inputs = self.fit_image(node, inputs);
        let inputs = self.ratio_definite(node, inputs);
        let ratio = self.ratio_cross_size(node, &inputs);
        let inputs = match ratio {
            Some((size, None)) => return LayoutOutput::from_outer_size(size),
            Some((_, Some(content))) => content,
            None => inputs,
        };
        self.tree.lookups += 1;
        let output = compute_cached_layout(self, node, inputs, |view, node, _| {
            view.tree.computed += 1;
            if let Some(grid) = view.tree.grid() {
                return if view.tree.displays_none(node) {
                    compute_hidden_layout(view, node)
                } else {
                    terminal_layout::compute(view, node, inputs, grid)
                };
            }
            let around = view.nest;
            view.nest = view.nest_in(node, around);
            let display = view.node(node).style.display;
            let has_children = !view.node(node).children.is_empty();
            let mut output = match (display, has_children) {
                (Display::None, _) => compute_hidden_layout(view, node),
                (Display::Block, true) => compute_block_layout(view, node, inputs, block),
                (Display::FlowRoot, true) => compute_block_layout(view, node, inputs, None),
                (Display::Flex, true) => compute_flex_layout(view, node, inputs, around),
                (Display::Grid, true) => compute_grid_layout(view, node, inputs),
                (_, false) => view.measure_leaf(node, inputs, false),
                // `Display::GridLanes`, which exists once any crate in the
                // build turns on taffy's `grid_lanes` (#8052). Nothing in NSH
                // sets it.
                #[allow(unreachable_patterns)]
                (_, true) => compute_grid_layout(view, node, inputs),
            };
            // The out-of-flow nodes this one is the containing block of, in
            // full layout passes only, as Taffy's tree does.
            if inputs.run_mode == RunMode::PerformLayout {
                compute_oof_layout(view, node, &mut output);
            }
            view.nest = around;
            output
        });
        if inputs.run_mode == RunMode::PerformLayout {
            self.tree.nodes[key(node)].last = Some((inputs, output.clone()));
        }
        if let Some((size, _)) = ratio {
            let size = Size {
                width: size.width.max(output.size.width),
                height: size.height.max(output.size.height),
            };
            return LayoutOutput::from_outer_size(size);
        }
        output
    }
}

impl<C, M> terminal_layout::Tree for View<'_, C, M>
where
    M: FnMut(LayoutInput, NodeId, Option<&mut C>, &Style, Aligned) -> LayoutOutput,
{
    fn style(&self, node: NodeId) -> &Style {
        &self.node(node).style
    }

    fn role(&self, node: NodeId) -> Role {
        self.node(node).role()
    }

    fn child_count(&self, node: NodeId) -> usize {
        self.node(node).children.len()
    }

    fn child(&self, node: NodeId, index: usize) -> NodeId {
        self.tree.laid_out(self.node(node).children[index])
    }

    fn is_root(&self, node: NodeId) -> bool {
        self.node(node).parent.get().is_none()
    }

    fn measures(&self, node: NodeId) -> bool {
        self.node(node).context.is_some()
    }

    fn measure(&mut self, node: NodeId, inputs: LayoutInput) -> LayoutOutput {
        self.measure_leaf(node, inputs, true)
    }

    fn layout(&mut self, node: NodeId, inputs: LayoutInput) -> LayoutOutput {
        View::compute_child_layout(self, node, inputs, None)
    }

    fn place(&mut self, node: NodeId, layout: &Layout) {
        LayoutPartialTree::set_unrounded_layout(self, node, layout);
    }

    fn framed(&self) -> bool {
        self.framed
    }

    fn insets(&self, node: NodeId) -> terminal_layout::Insets {
        self.node(node).insets()
    }

    fn set_insets(&mut self, node: NodeId, insets: terminal_layout::Insets) {
        let n = &mut self.tree.nodes[key(node)];
        if n.insets() != insets {
            n.terminal().insets = insets;
        }
    }

    fn set_labelled(&mut self, node: NodeId, labelled: terminal_layout::Labelled) {
        let n = &mut self.tree.nodes[key(node)];
        if n.terminal.is_some() || labelled != terminal_layout::Labelled::No {
            n.terminal().labelled = labelled;
        }
    }

    fn set_framed(&mut self, framed: bool) {
        self.framed = framed;
    }

    fn page(&self) -> crate::Color {
        self.tree.grid().map_or(crate::Color::BLACK, |g| g.page)
    }

    fn backdrop(&self, node: NodeId) -> Option<crate::Color> {
        let mut at = self.tree.parent(node);
        while let Some(n) = at {
            let fill = self.tree.nodes[key(n)].role().fill;
            if fill.0 & 0xff == 0xff {
                return Some(fill);
            }
            at = self.tree.parent(n);
        }
        None
    }

    fn placed(&self, node: NodeId) -> Layout {
        *self.tree.unrounded_layout(node)
    }

    fn parent(&self, node: NodeId) -> Option<NodeId> {
        self.tree.parent(node)
    }

    fn host(&self, node: NodeId) -> Option<NodeId> {
        self.node(node).host.get()
    }
}

impl<C, M> TraversePartialTree for View<'_, C, M>
where
    M: FnMut(LayoutInput, NodeId, Option<&mut C>, &Style, Aligned) -> LayoutOutput,
{
    type ChildIter<'a>
        = ChildIds<'a, C>
    where
        Self: 'a;

    fn child_ids(&self, parent: NodeId) -> Self::ChildIter<'_> {
        ChildIds {
            tree: self.tree,
            children: self.node(parent).children.iter(),
        }
    }

    fn child_count(&self, parent: NodeId) -> usize {
        self.node(parent).children.len()
    }

    fn get_child_id(&self, parent: NodeId, index: usize) -> NodeId {
        self.tree.laid_out(self.node(parent).children[index])
    }
}

/// The children a node lays out: its own, each through the holders it is
/// ([`LayoutTree::laid_out`]).
struct ChildIds<'a, C> {
    tree: &'a LayoutTree<C>,
    children: std::slice::Iter<'a, NodeId>,
}

impl<C> Iterator for ChildIds<'_, C> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        self.children.next().map(|&child| self.tree.laid_out(child))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.children.size_hint()
    }
}

impl<C, M> TraverseTree for View<'_, C, M> where
    M: FnMut(LayoutInput, NodeId, Option<&mut C>, &Style, Aligned) -> LayoutOutput
{
}

impl<C, M> LayoutPartialTree for View<'_, C, M>
where
    M: FnMut(LayoutInput, NodeId, Option<&mut C>, &Style, Aligned) -> LayoutOutput,
{
    type CoreContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;

    // `Style`'s default, Taffy's `DefaultCheapStr` with `std`.
    type CustomIdent = String;

    fn get_core_container_style(&self, node: NodeId) -> Self::CoreContainerStyle<'_> {
        &self.node(node).style
    }

    fn set_unrounded_layout(&mut self, node: NodeId, layout: &Layout) {
        // Laid out in the place of the holders around it: the outermost
        // takes its box where it was placed, each holder inside it and the
        // node itself sit at the origin of the one around them.
        let mut node = node;
        let mut own = *layout;
        while let Some(parent) = self.tree.nodes[key(node)].parent.get()
            && self.tree.through(parent)
        {
            own.location = taffy::Point::ZERO;
            self.tree.set_unrounded(node, own);
            node = parent;
            own = Layout {
                location: layout.location,
                size: layout.size,
                ..Layout::with_order(layout.order)
            };
        }
        self.tree.set_unrounded(node, own);
    }

    fn resolve_calc_value(&self, _: taffy::CalcHandle, _: f32) -> f32 {
        0.0
    }

    fn compute_child_layout(&mut self, node: NodeId, inputs: LayoutInput) -> LayoutOutput {
        View::compute_child_layout(self, node, inputs, None)
    }
}

impl<C, M> LayoutContainingBlock for View<'_, C, M>
where
    M: FnMut(LayoutInput, NodeId, Option<&mut C>, &Style, Aligned) -> LayoutOutput,
{
    type OofItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_oof_item_style(&self, node: NodeId) -> Self::OofItemStyle<'_> {
        &self.node(node).style
    }

    // Kept for Taffy's rounding pass alone, which the core does not run.
    fn clear_hoisted_children(&mut self, _: NodeId) {}

    fn add_hoisted_children(&mut self, _: NodeId, _: &[NodeId]) {}

    fn get_detailed_layout_info(&self, node: NodeId) -> &DetailedLayoutInfo {
        &self.node(node).detailed
    }
}

impl<C, M> CacheTree for View<'_, C, M>
where
    M: FnMut(LayoutInput, NodeId, Option<&mut C>, &Style, Aligned) -> LayoutOutput,
{
    fn cache_get(&self, node: NodeId, input: &LayoutInput) -> Option<LayoutOutput> {
        let n = &self.tree.nodes[key(node)];
        // The output of its last full layout is kept once, in `last`.
        let last = n
            .last
            .as_ref()
            .map(|(given, output)| (self.keyed(node, *given), output));
        n.cache.get(
            &self.keyed(node, *input),
            self.keyed_nest(node),
            last.as_ref().map(|(given, output)| (given, *output)),
        )
    }

    fn cache_store(&mut self, node: NodeId, input: &LayoutInput, output: LayoutOutput) {
        // Keyed once it is laid out, which tells what it reads.
        let input = self.keyed(node, *input);
        let nest = self.keyed_nest(node);
        let cache = &mut self.tree.nodes[key(node)].cache;
        cache.store(&input, nest, output);
    }

    fn cache_clear(&mut self, node: NodeId) {
        self.tree.nodes[key(node)].clear_cache();
    }
}

impl<C, M> LayoutBlockContainer for View<'_, C, M>
where
    M: FnMut(LayoutInput, NodeId, Option<&mut C>, &Style, Aligned) -> LayoutOutput,
{
    type BlockContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type BlockItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_block_container_style(&self, node: NodeId) -> Self::BlockContainerStyle<'_> {
        &self.node(node).style
    }

    fn get_block_child_style(&self, child: NodeId) -> Self::BlockItemStyle<'_> {
        &self.node(child).style
    }

    fn compute_block_child_layout(
        &mut self,
        node: NodeId,
        inputs: LayoutInput,
        block: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        View::compute_child_layout(self, node, inputs, block)
    }
}

fn is_row(direction: FlexDirection) -> bool {
    matches!(direction, FlexDirection::Row | FlexDirection::RowReverse)
}

/// Whether `item`'s `aspectRatio` may take its cross size from the main
/// size it is flexed to in `container`. Not in a column where it stretches:
/// CSS makes the line as wide as the item's content there. Nor in a column
/// where nothing but its content says how tall it is: the ratio then takes
/// the height from the width.
fn flexing_sets_ratio(item: &Style, container: &Style) -> bool {
    let align = item.align_self.unwrap_or(container.align_items);
    let stretched = matches!(align, AlignItems::STRETCH | AlignItems::NORMAL)
        && !item.margin.left.is_auto()
        && !item.margin.right.is_auto();
    let sized = !item.flex_basis.is_auto() || !item.size.height.is_auto();
    is_row(container.flex_direction) || (!stretched && sized)
}

/// Whether the cross size of a flex item is its main size by its
/// `aspectRatio` and nothing else: it is to follow the size the item is
/// flexed to ([`View::ratio_cross_size`]), where Taffy would take it from
/// the `width` (in a row) its style asks for. With a minimum or maximum
/// across, which the ratio carries over to the main size, or a percentage
/// that may have nothing to be of, it is left to Taffy.
fn ratio_follows_flexing(style: &Style, container: &Style) -> bool {
    let row = is_row(container.flex_direction);
    let (main, cross, min, max, of) = if row {
        (
            style.size.width,
            style.size.height,
            style.min_size.height,
            style.max_size.height,
            container.size.width,
        )
    } else {
        (
            style.size.height,
            style.size.width,
            style.min_size.width,
            style.max_size.width,
            container.size.height,
        )
    };
    let length = |v: Dimension| v.into_raw().tag() == CompactLength::LENGTH_TAG;
    let percent = main.into_raw().tag() == CompactLength::PERCENT_TAG;
    let unset = |v: LengthPercentageAuto| v.is_auto() || v == LengthPercentageAuto::length(0.0);
    (length(main) || (percent && length(of)))
        && flexing_sets_ratio(style, container)
        && cross.is_auto()
        && unset(min)
        && max.is_auto()
}

/// A flex item's style as Taffy's flexbox reads it: without the
/// `aspectRatio` that [`ratio_follows_flexing`] applies later.
struct FlexItemStyle<'a> {
    style: &'a Style,
    aspect_ratio: Option<f32>,
}

impl CoreStyle for FlexItemStyle<'_> {
    type CustomIdent = <Style as CoreStyle>::CustomIdent;

    fn box_generation_mode(&self) -> BoxGenerationMode {
        self.style.box_generation_mode()
    }
    fn is_block(&self) -> bool {
        self.style.is_block()
    }
    fn is_compressible_replaced(&self) -> bool {
        self.style.is_compressible_replaced()
    }
    fn is_replaced(&self) -> bool {
        self.style.is_replaced()
    }
    fn box_sizing(&self) -> BoxSizing {
        self.style.box_sizing()
    }
    fn direction(&self) -> Direction {
        self.style.direction()
    }
    fn overflow(&self) -> Point<Overflow> {
        self.style.overflow()
    }
    fn scrollbar_width(&self) -> f32 {
        self.style.scrollbar_width()
    }
    fn position(&self) -> Position {
        self.style.position()
    }
    fn inset(&self) -> Rect<LengthPercentageAuto> {
        self.style.inset()
    }
    fn is_containing_block(&self) -> ContainingBlockClaims {
        self.style.is_containing_block()
    }
    fn size(&self) -> Size<Dimension> {
        self.style.size()
    }
    fn min_size(&self) -> Size<LengthPercentageAuto> {
        self.style.min_size()
    }
    fn max_size(&self) -> Size<LengthPercentageAuto> {
        self.style.max_size()
    }
    fn aspect_ratio(&self) -> Option<f32> {
        self.aspect_ratio
    }
    fn margin(&self) -> Rect<LengthPercentageAuto> {
        self.style.margin()
    }
    fn padding(&self) -> Rect<LengthPercentage> {
        self.style.padding()
    }
    fn border(&self) -> Rect<LengthPercentage> {
        self.style.border()
    }
    fn contain(&self) -> Contain {
        self.style.contain()
    }
}

impl FlexboxItemStyle for FlexItemStyle<'_> {
    fn flex_basis(&self) -> Dimension {
        self.style.flex_basis()
    }
    fn flex_grow(&self) -> f32 {
        self.style.flex_grow()
    }
    fn flex_shrink(&self) -> f32 {
        self.style.flex_shrink()
    }
    fn align_self(&self) -> Option<AlignSelf> {
        self.style.align_self()
    }
}

impl<C, M> LayoutFlexboxContainer for View<'_, C, M>
where
    M: FnMut(LayoutInput, NodeId, Option<&mut C>, &Style, Aligned) -> LayoutOutput,
{
    type FlexboxContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = FlexItemStyle<'a>
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, node: NodeId) -> Self::FlexboxContainerStyle<'_> {
        &self.node(node).style
    }

    fn get_flexbox_child_style(&self, child: NodeId) -> Self::FlexboxItemStyle<'_> {
        let style = &self.node(child).style;
        FlexItemStyle {
            style,
            aspect_ratio: style.aspect_ratio.filter(|_| {
                self.tree.grid().is_some()
                    || self.tree.layout_parent(child).is_none_or(|parent| {
                        !ratio_follows_flexing(style, &self.node(parent).style)
                    })
            }),
        }
    }
}

impl<C, M> LayoutGridContainer for View<'_, C, M>
where
    M: FnMut(LayoutInput, NodeId, Option<&mut C>, &Style, Aligned) -> LayoutOutput,
{
    type GridContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type GridItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_grid_container_style(&self, node: NodeId) -> Self::GridContainerStyle<'_> {
        &self.node(node).style
    }

    fn get_grid_child_style(&self, child: NodeId) -> Self::GridItemStyle<'_> {
        &self.node(child).style
    }

    fn set_detailed_grid_info(&mut self, node: NodeId, info: DetailedGridInfo) {
        self.tree.nodes[key(node)].detailed = DetailedLayoutInfo::Grid(Box::new(info));
    }
}

/// Deterministic hash of a [`taffy::Style`] consistent with `PartialEq`
/// (`a == b` implies `hash_taffy_style(a) == hash_taffy_style(b)`).
fn hash_taffy_style(s: &Style) -> u64 {
    #[inline]
    fn f32_bits(v: f32) -> u32 {
        if v == 0.0 { 0 } else { v.to_bits() }
    }
    #[inline]
    fn compact_bits(c: taffy::CompactLength) -> u64 {
        let v = c.value().to_bits();
        let v = if v == 0x8000_0000 { 0 } else { v };
        (c.tag() as u64) | ((v as u64) << 32)
    }
    #[inline]
    fn align_items_bits(a: taffy::AlignItems) -> u64 {
        (a.keyword as u64) | ((a.safety as u64) << 4)
    }
    #[inline]
    fn opt_align_items_bits(a: Option<taffy::AlignSelf>) -> u64 {
        match a {
            None => 0,
            Some(v) => 1 | (align_items_bits(v) << 1),
        }
    }
    #[inline]
    fn align_content_bits(a: taffy::AlignContent) -> u64 {
        (a.keyword as u64) | ((a.safety as u64) << 4)
    }
    #[inline]
    fn overflow_bits(o: taffy::Overflow) -> u64 {
        match o {
            taffy::Overflow::Visible => 0,
            taffy::Overflow::Clip => 1,
            taffy::Overflow::Hidden => 2,
            taffy::Overflow::Scroll => 3,
        }
    }
    fn hash_track(h: &mut FxHasher, t: &taffy::TrackSizingFunction) {
        h.write_u64(compact_bits(t.min.into_raw()));
        h.write_u64(compact_bits(t.max.into_raw()));
    }
    fn hash_template(h: &mut FxHasher, tracks: &[taffy::GridTemplateComponent<String>]) {
        h.write_usize(tracks.len());
        for c in tracks {
            match c {
                taffy::GridTemplateComponent::Single(t) => {
                    h.write_u8(0);
                    hash_track(h, t);
                }
                taffy::GridTemplateComponent::Repeat(r) => {
                    h.write_u8(1);
                    match r.count {
                        taffy::RepetitionCount::AutoFill => h.write_u32(0),
                        taffy::RepetitionCount::AutoFit => h.write_u32(1),
                        taffy::RepetitionCount::Count(n) => h.write_u32(2 | ((n as u32) << 2)),
                    }
                    h.write_usize(r.tracks.len());
                    for t in &r.tracks {
                        hash_track(h, t);
                    }
                    h.write_usize(r.line_names.len());
                    for names in &r.line_names {
                        h.write_usize(names.len());
                        for name in names {
                            name.hash(h);
                        }
                    }
                }
            }
        }
    }
    fn hash_placement(h: &mut FxHasher, p: &taffy::GridPlacement<String>) {
        match p {
            taffy::GridPlacement::Auto => h.write_u8(0),
            taffy::GridPlacement::Line(line) => {
                h.write_u8(1);
                h.write_i16(line.as_i16());
            }
            taffy::GridPlacement::NamedLine(name, idx) => {
                h.write_u8(2);
                name.hash(h);
                h.write_i16(*idx);
            }
            taffy::GridPlacement::Span(n) => {
                h.write_u8(3);
                h.write_u16(*n);
            }
            taffy::GridPlacement::NamedSpan(name, n) => {
                h.write_u8(4);
                name.hash(h);
                h.write_u16(*n);
            }
        }
    }

    let display = match s.display {
        Display::Block => 0u64,
        Display::FlowRoot => 1,
        Display::Flex => 2,
        Display::Grid => 3,
        Display::None => 4,
        // `GridLanes`, with taffy's `grid_lanes`.
        #[allow(unreachable_patterns)]
        _ => 5,
    };
    let box_sizing = match s.box_sizing {
        taffy::BoxSizing::BorderBox => 0u64,
        taffy::BoxSizing::ContentBox => 1,
    };
    let direction = match s.direction {
        taffy::Direction::Ltr => 0u64,
        taffy::Direction::Rtl => 1,
    };
    let contain = u64::from(s.contain.contains(taffy::Contain::LAYOUT))
        | (u64::from(s.contain.contains(taffy::Contain::PAINT)) << 1);
    let position = match s.position {
        taffy::Position::Static => 0u64,
        taffy::Position::Relative => 1,
        taffy::Position::Absolute => 2,
        taffy::Position::Fixed => 3,
        taffy::Position::Sticky => 4,
    };
    let text_align = match s.text_align {
        taffy::TextAlign::Auto => 0u64,
        taffy::TextAlign::LegacyLeft => 1,
        taffy::TextAlign::LegacyRight => 2,
        taffy::TextAlign::LegacyCenter => 3,
    };
    let flex_direction = match s.flex_direction {
        FlexDirection::Row => 0u64,
        FlexDirection::Column => 1,
        FlexDirection::RowReverse => 2,
        FlexDirection::ColumnReverse => 3,
    };
    let flex_wrap = match s.flex_wrap {
        FlexWrap::NoWrap => 0u64,
        FlexWrap::Wrap => 1,
        FlexWrap::WrapReverse => 2,
        // `Balance` and `BalanceReverse`, with taffy's `flexbox_balance`.
        #[allow(unreachable_patterns)]
        _ => 3,
    };
    let grid_auto_flow = match s.grid_auto_flow {
        taffy::GridAutoFlow::Row => 0u64,
        taffy::GridAutoFlow::Column => 1,
        taffy::GridAutoFlow::RowDense => 2,
        taffy::GridAutoFlow::ColumnDense => 3,
    };

    let flags = display
        | (u64::from(s.item_is_table) << 3)
        | (u64::from(s.item_is_replaced) << 4)
        | (u64::from(s.item_is_compressible_replaced) << 5)
        | (box_sizing << 6)
        | (direction << 7)
        | (overflow_bits(s.overflow.x) << 8)
        | (overflow_bits(s.overflow.y) << 10)
        | (contain << 12)
        | (position << 14)
        | (text_align << 17)
        | (flex_direction << 19)
        | (flex_wrap << 21)
        | (grid_auto_flow << 24)
        | (align_items_bits(s.align_items) << 26)
        | (align_items_bits(s.justify_items) << 32)
        | (align_content_bits(s.align_content) << 38)
        | (align_content_bits(s.justify_content) << 44)
        | (opt_align_items_bits(s.align_self) << 50)
        | (opt_align_items_bits(s.justify_self) << 57);

    let mut h = FxHasher::default();
    h.write_u64(flags);
    h.write_u64((f32_bits(s.flex_grow) as u64) | ((f32_bits(s.flex_shrink) as u64) << 32));
    h.write_u32(f32_bits(s.scrollbar_width));
    match s.aspect_ratio {
        None => h.write_u8(0),
        Some(v) => {
            h.write_u8(1);
            h.write_u32(f32_bits(v));
        }
    }

    h.write_u64(compact_bits(s.size.width.into_raw()));
    h.write_u64(compact_bits(s.size.height.into_raw()));
    h.write_u64(compact_bits(s.min_size.width.into_raw()));
    h.write_u64(compact_bits(s.min_size.height.into_raw()));
    h.write_u64(compact_bits(s.max_size.width.into_raw()));
    h.write_u64(compact_bits(s.max_size.height.into_raw()));
    h.write_u64(compact_bits(s.gap.width.into_raw()));
    h.write_u64(compact_bits(s.gap.height.into_raw()));
    h.write_u64(compact_bits(s.flex_basis.into_raw()));

    h.write_u64(compact_bits(s.inset.left.into_raw()));
    h.write_u64(compact_bits(s.inset.right.into_raw()));
    h.write_u64(compact_bits(s.inset.top.into_raw()));
    h.write_u64(compact_bits(s.inset.bottom.into_raw()));

    h.write_u64(compact_bits(s.margin.left.into_raw()));
    h.write_u64(compact_bits(s.margin.right.into_raw()));
    h.write_u64(compact_bits(s.margin.top.into_raw()));
    h.write_u64(compact_bits(s.margin.bottom.into_raw()));

    h.write_u64(compact_bits(s.padding.left.into_raw()));
    h.write_u64(compact_bits(s.padding.right.into_raw()));
    h.write_u64(compact_bits(s.padding.top.into_raw()));
    h.write_u64(compact_bits(s.padding.bottom.into_raw()));

    h.write_u64(compact_bits(s.border.left.into_raw()));
    h.write_u64(compact_bits(s.border.right.into_raw()));
    h.write_u64(compact_bits(s.border.top.into_raw()));
    h.write_u64(compact_bits(s.border.bottom.into_raw()));

    // Fast path: non-grid styles leave all grid fields empty / auto.
    let has_grid = !s.grid_template_rows.is_empty()
        || !s.grid_template_columns.is_empty()
        || !s.grid_auto_rows.is_empty()
        || !s.grid_auto_columns.is_empty()
        || s.grid_template_areas.is_some()
        || !s.grid_template_column_names.is_empty()
        || !s.grid_template_row_names.is_empty()
        || !matches!(s.grid_row.start, taffy::GridPlacement::Auto)
        || !matches!(s.grid_row.end, taffy::GridPlacement::Auto)
        || !matches!(s.grid_column.start, taffy::GridPlacement::Auto)
        || !matches!(s.grid_column.end, taffy::GridPlacement::Auto);
    if has_grid {
        hash_template(&mut h, &s.grid_template_rows);
        hash_template(&mut h, &s.grid_template_columns);
        h.write_usize(s.grid_auto_rows.len());
        for t in &s.grid_auto_rows {
            hash_track(&mut h, t);
        }
        h.write_usize(s.grid_auto_columns.len());
        for t in &s.grid_auto_columns {
            hash_track(&mut h, t);
        }
        if let Some(areas) = &s.grid_template_areas {
            h.write_u8(1);
            h.write_u16(areas.row_count);
            h.write_u16(areas.column_count);
            h.write_usize(areas.areas.len());
            for a in &areas.areas {
                a.name.hash(&mut h);
                h.write_u16(a.row_start);
                h.write_u16(a.row_end);
                h.write_u16(a.column_start);
                h.write_u16(a.column_end);
            }
        } else {
            h.write_u8(0);
        }
        h.write_usize(s.grid_template_column_names.len());
        for names in &s.grid_template_column_names {
            h.write_usize(names.len());
            for name in names {
                name.hash(&mut h);
            }
        }
        h.write_usize(s.grid_template_row_names.len());
        for names in &s.grid_template_row_names {
            h.write_usize(names.len());
            for name in names {
                name.hash(&mut h);
            }
        }
        hash_placement(&mut h, &s.grid_row.start);
        hash_placement(&mut h, &s.grid_row.end);
        hash_placement(&mut h, &s.grid_column.start);
        hash_placement(&mut h, &s.grid_column.end);
    }

    let mut x = h.finish();
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use rustc_hash::FxHashSet;
    use taffy::{
        AlignItems, AvailableSpace, Dimension, Display, FlexDirection, GridPlacement,
        JustifyContent, LengthPercentage, LengthPercentageAuto, Line, Rect, Size, Style,
    };

    use super::{LayoutTree, SHARED_SETS, SHARED_WAYS, hash_taffy_style};

    fn distinct_row_styles(count: usize) -> Vec<Style> {
        (0..count)
            .map(|i| {
                let n = (i + 1) as f32;
                Style {
                    display: Display::Flex,
                    flex_direction: if i % 2 == 0 {
                        FlexDirection::Row
                    } else {
                        FlexDirection::Column
                    },
                    size: Size {
                        width: Dimension::length(40.0 + n * 4.0),
                        height: Dimension::length(20.0 + (i % 5) as f32 * 4.0),
                    },
                    padding: Rect {
                        left: LengthPercentage::length(n),
                        right: LengthPercentage::length(n),
                        top: LengthPercentage::length(2.0),
                        bottom: LengthPercentage::length(2.0),
                    },
                    margin: Rect {
                        left: LengthPercentageAuto::length((i % 3) as f32 * 2.0),
                        right: LengthPercentageAuto::length(0.0),
                        top: LengthPercentageAuto::length(0.0),
                        bottom: LengthPercentageAuto::length(0.0),
                    },
                    gap: Size {
                        width: LengthPercentage::length((i % 4) as f32 * 4.0),
                        height: LengthPercentage::length(0.0),
                    },
                    align_items: if i % 3 == 0 {
                        AlignItems::CENTER
                    } else {
                        AlignItems::STRETCH
                    },
                    justify_content: if i % 4 == 0 {
                        JustifyContent::SPACE_BETWEEN
                    } else {
                        JustifyContent::FLEX_START
                    },
                    flex_grow: if i % 5 == 0 { 1.0 } else { 0.0 },
                    ..Style::DEFAULT
                }
            })
            .collect()
    }

    /// A column laid out as a root without a width of its own is as wide as
    /// its item before flexing, and the item as its `aspectRatio` makes it
    /// from the height it is flexed to (Chrome's sizes).
    #[test]
    fn a_root_column_is_as_wide_as_its_item_before_flexing() {
        let mut tree = LayoutTree::<()>::with_capacity(0);
        let item = tree.new_leaf(Style {
            display: Display::Flex,
            flex_grow: 1.0,
            size: Size {
                width: Dimension::auto(),
                height: Dimension::length(100.0),
            },
            min_size: Size {
                width: LengthPercentageAuto::length(0.0),
                height: LengthPercentageAuto::length(0.0),
            },
            aspect_ratio: Some(2.0),
            ..Style::DEFAULT
        });
        let root = tree.new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::FLEX_START,
                size: Size {
                    width: Dimension::auto(),
                    height: Dimension::length(200.0),
                },
                ..Style::DEFAULT
            },
            &[item],
        );
        let space = Size {
            width: AvailableSpace::MaxContent,
            height: AvailableSpace::MaxContent,
        };
        tree.compute_layout_with_measure(root, space, |input, _, _, style, _| {
            taffy::compute_leaf_layout(input, style, |_, _| 0.0, |_, _| Size::ZERO)
        });
        let size = |node| tree.unrounded_layout(node).size;
        assert_eq!((size(root).width, size(root).height), (200.0, 200.0));
        assert_eq!((size(item).width, size(item).height), (400.0, 200.0));
    }

    #[test]
    fn layout_node_size() {
        // A node's style is shared, not kept in it ([`super::LayoutTree::share`]).
        let node = std::mem::size_of::<super::LayoutNode<u64>>();
        eprintln!("LayoutNode {node} B");
        assert!(node <= 420, "LayoutNode grew to {node} bytes");
    }

    #[test]
    fn hash_taffy_style_consistency_and_neg_zero() {
        let pos = Style {
            flex_grow: 0.0,
            flex_shrink: 0.0,
            scrollbar_width: 0.0,
            aspect_ratio: Some(0.0),
            padding: Rect::length(0.0),
            ..Style::DEFAULT
        };
        let neg = Style {
            flex_grow: -0.0,
            flex_shrink: -0.0,
            scrollbar_width: -0.0,
            aspect_ratio: Some(-0.0),
            padding: Rect::length(-0.0),
            ..Style::DEFAULT
        };
        // Direct f32 fields treat -0.0 == 0.0 in PartialEq, so hashes must match.
        let pos_f32_only = Style {
            padding: Rect::length(0.0),
            ..pos.clone()
        };
        let neg_f32_only = Style {
            padding: Rect::length(0.0),
            ..neg.clone()
        };
        assert_eq!(pos_f32_only, neg_f32_only);
        assert_eq!(
            hash_taffy_style(&pos_f32_only),
            hash_taffy_style(&neg_f32_only)
        );
        // Normalized CompactLength zeroes also hash identically.
        assert_eq!(hash_taffy_style(&pos), hash_taffy_style(&neg));

        // Grid fields participate in the hash.
        let grid_a = Style {
            display: Display::Grid,
            grid_row: Line {
                start: GridPlacement::Line(1.into()),
                end: GridPlacement::Span(2),
            },
            ..Style::DEFAULT
        };
        let grid_b = Style {
            display: Display::Grid,
            grid_row: Line {
                start: GridPlacement::Line(2.into()),
                end: GridPlacement::Span(2),
            },
            ..Style::DEFAULT
        };
        assert_ne!(grid_a, grid_b);
        assert_ne!(hash_taffy_style(&grid_a), hash_taffy_style(&grid_b));
    }

    #[test]
    fn share_deduplicates_repeating_row_styles_and_stays_bounded() {
        for style_count in [11usize, 32, 64] {
            let mut tree = LayoutTree::<()>::with_capacity(0);
            let templates = distinct_row_styles(style_count);
            let mut first_row: Vec<Rc<Style>> = Vec::with_capacity(style_count);
            let mut ptrs: FxHashSet<*const Style> = FxHashSet::default();

            for row in 0..3_000 {
                for (i, tpl) in templates.iter().enumerate() {
                    let shared = tree.share(tpl.clone());
                    assert_eq!(*shared, *tpl);
                    ptrs.insert(Rc::as_ptr(&shared));
                    if row == 0 {
                        first_row.push(shared);
                    } else if style_count <= 32 {
                        assert!(
                            Rc::ptr_eq(&shared, &first_row[i]),
                            "expected style {i} on row {row} to reuse shared Rc"
                        );
                    }
                }
            }
            // For 11 and 32 styles, every single style across all 3,000 rows
            // shares one Rc allocation. For 64 styles, at most a tiny handful
            // of sets can exceed 4 ways, still saving >99% of allocations.
            if style_count <= 32 {
                assert_eq!(ptrs.len(), style_count);
            } else {
                assert!(
                    ptrs.len() <= style_count * 4,
                    "expected high sharing for {style_count} styles, got {} unique Rcs",
                    ptrs.len()
                );
            }
        }

        // Bounded memory: cycling through far more unique transient styles than
        // cache capacity must evict old entries rather than leaking them.
        let mut tree = LayoutTree::<()>::with_capacity(0);
        let cap = SHARED_SETS * SHARED_WAYS;
        let mut weaks = Vec::new();
        for i in 0..(cap * 8) {
            let style = Style {
                size: Size {
                    width: Dimension::length((i + 1) as f32),
                    height: Dimension::auto(),
                },
                ..Style::DEFAULT
            };
            let rc = tree.share(style);
            weaks.push(Rc::downgrade(&rc));
        }
        let retained = weaks.iter().filter(|w| w.upgrade().is_some()).count();
        assert!(
            retained <= cap,
            "cache retained {retained} styles, exceeding cap {cap}"
        );
    }

    #[test]
    fn restyling_a_node_alone_in_its_style_keeps_it_out_of_the_shared_cache() {
        let styles = distinct_row_styles(64);
        let mut tree = LayoutTree::<()>::with_capacity(1);
        let node = tree.new_leaf(styles[0].clone());
        // Restyled anew every time (an animated `left`): after three misses
        // the node keeps its styles to itself and stops filling the cache.
        for (i, style) in styles[1..].iter().enumerate() {
            assert!(tree.set_style(node, style.clone()));
            let own = &tree.nodes[super::key(node)].style;
            assert_eq!(**own, *style);
            if i >= usize::from(super::OWN_AFTER) {
                assert_eq!(Rc::strong_count(own), 1, "restyle {i} is the node's own");
            }
        }
        // The creation style and the first two restyles' stay; the third's
        // was let go of on the fourth.
        let cached = tree.shared.iter().flatten().flatten().count();
        assert_eq!(cached, 3);
    }

    #[test]
    fn restyling_alike_nodes_to_one_style_still_shares_it() {
        let styles = distinct_row_styles(2);
        let mut tree = LayoutTree::<()>::with_capacity(100);
        let nodes: Vec<_> = (0..100).map(|_| tree.new_leaf(styles[0].clone())).collect();
        for &node in &nodes {
            assert!(tree.set_style(node, styles[1].clone()));
        }
        let first = tree.nodes[super::key(nodes[0])].style.clone();
        for &node in &nodes {
            assert!(Rc::ptr_eq(&tree.nodes[super::key(node)].style, &first));
        }
        // Toggling between a style of its own (hover) and the common one
        // shares the common one every time.
        let hover = distinct_row_styles(3).pop().unwrap();
        for _ in 0..3 {
            for &node in &nodes {
                assert!(tree.set_style(node, hover.clone()));
                assert!(tree.set_style(node, styles[1].clone()));
                assert!(Rc::ptr_eq(&tree.nodes[super::key(node)].style, &first));
            }
        }
    }

    #[test]
    #[ignore = "micro-benchmark"]
    fn bench_layout_style_sharing() {
        let rows = 3_000usize;
        let per_row = 11usize;
        let templates = distinct_row_styles(per_row);
        let mut tree = LayoutTree::<()>::with_capacity(rows * per_row);
        let start = std::time::Instant::now();
        let mut ids = Vec::with_capacity(rows * per_row);
        for _ in 0..rows {
            for tpl in &templates {
                ids.push(tree.new_leaf(tpl.clone()));
            }
        }
        let elapsed = start.elapsed();
        let mut ptrs: FxHashSet<*const Style> = FxHashSet::default();
        for id in ids {
            ptrs.insert(Rc::as_ptr(&tree.nodes[super::key(id)].style));
        }
        eprintln!(
            "bench_layout_style_sharing: {} styles ({} rows x {} distinct) -> {} unique Rc<Style> in {:.2} ms",
            rows * per_row,
            rows,
            per_row,
            ptrs.len(),
            elapsed.as_secs_f64() * 1000.0,
        );
        assert_eq!(ptrs.len(), per_row);
    }
}
