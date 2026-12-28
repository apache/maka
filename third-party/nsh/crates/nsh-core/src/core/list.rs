//! Virtualized list state: item sizes, offsets, the render window and cell
//! recycling. Pure bookkeeping; the core feeds it measurements and scroll
//! offsets and applies its decisions to the tree.
//!
//! Positions are computed along the list's main axis in *natural*
//! coordinates (distance from the start of the content: padding, header,
//! items, footer). An inverted list lays the same content out from the end
//! of the scroll view (item 0 at the bottom) and keeps its distance from
//! the end while content changes, like React Native's inverted lists.
//!
//! # Binding cells
//!
//! The window (sparse prefix sums over measured row deltas) renders one extra screen above
//! and below the viewport, at most [`MAX_OVERSCAN`], less once its rows are
//! laid out and cost many native views ([`ListState::update_cost`]). The core
//! asks JS to bind cells with
//! `__nsh_list(listId, [slot, index, …])`; JS updates a cell's content inside
//! `batch` and then sets its `cellIndex` to confirm, and only confirmed cells
//! are measured and positioned. New cells are created with their first
//! index. The engine runs at most 8 "bind → JS → layout" rounds per frame,
//! merged into one batch.
//!
//! A slot remembers the item JS was last asked to show (`requested`), so
//! what is still to bind is always derived from the current assignment:
//! nothing stale is queued. Cells whose item moved (a splice) learn their
//! new index in the same commit, and so does every cell in the viewport and
//! ahead of it in the scroll direction, as far as the next few frames of
//! the scroll go ([`URGENT_STEPS`]): the rows bound now reach the screen a
//! frame or two later, after the engine's turn and the main thread's. A list with `paced` set (the
//! runtime's) leaves the rest of the overscan pending: the engine binds it
//! with `take_paced`, nearest the leading edge first, as its per-turn
//! budget allows, and asks for a display frame while some is left.
//!
//! Row-local state travels with recycled cells, so
//! apps keep it outside, keyed by id. Unbound cells keep their last content:
//! the core moves those in the render window out of sight (never with a NaN
//! frame; cells never placed are skipped) and hides them from touches and
//! screen readers until they are placed again (`Core::set_spare`). An item
//! shows in one cell at most: a cell whose item went reads the item now at
//! its old index, which is its own unless another cell moved there with
//! it; then the lists let its content go before it reads there, and it
//! is the first cell a new item takes. The
//! header, footer and empty placeholder are cells with a role
//! (`slot="header"`, ...) and are never recycled. A list under
//! `display: none` has no size and is not updated: it keeps its window
//! and its bound cells until it shows again. Each cell is a Taffy root
//! of its own (its width follows the list's cross axis), so scrolling
//! relays out dirty cells only.
//!
//! # Scroll commands
//!
//! `scrollToEnd` / `scrollToIndex` resolve with estimated sizes for rows
//! never rendered, so the first offset is off. Their target stays pinned:
//! after each round of measurements the list follows it (`follow_pin`),
//! retargeting an animated scroll in flight, until the rows in the
//! viewport are measured, the user scrolls away or the items change. The
//! End key of the desktops and the web is one of them (`Core::key_scrolled`):
//! the platform animates to the end it knows, the list follows the real
//! one, and any other scroll key leaves the target. An animated scroll
//! that moves away from its target once every scroll the core issued is
//! applied was taken over by the user (a wheel, a drag, the scroll bar).
//!
//! # In its parent's viewport
//!
//! A list with `viewport="parent"` has no scroll view of its own: it lies in
//! its parent's layout at its full length (a layout-only Taffy child, the
//! spacer, is `content_len` long) and is virtualized against the nearest
//! scroll view around it on its axis, or the root view it is in
//! ([`Outer`]). The core feeds the state that view's offset less the
//! list's start in its content (negative while the list starts below the
//! viewport's start) and that view's viewport, so the window, `onLoadMore`
//! and viewability work in the list's coordinates as they do for a list
//! of its own. The scroll view moves only for changes wholly above the top
//! of its viewport, as a browser's scroll anchoring does: rows measured or
//! spliced above the first visible row while the list's start is scrolled
//! past. Inverted lists and `maintainVisibleContentPosition` need a scroll
//! view of their own and are off. Sticky rows stick to the view's viewport:
//! their ranges are in its offsets, and the last one stops at the end of
//! the list's content, as CSS `position: sticky` stops at its container's.

use std::collections::BTreeMap;

use rustc_hash::FxHashMap;

use crate::{
    geometry::{Points, Size},
    list_diff::ListDiff,
    ops::{CellSlot, EventKind, ListAlignment, ListContentStyle, Viewability},
    text_source::{SourcePoint, SourcePosition},
};

/// Maximum entries per [`DeltaBlock`] before splitting.
const DELTA_BLOCK_MAX: usize = 64;
/// Target entries per [`DeltaBlock`] when bulk-rebuilding, leaving headroom
/// before a split.
const DELTA_BLOCK_FILL: usize = 48;

/// Largest estimate whose rows' deltas are shifted in place. A delta is the
/// `f64` difference of two `f32`s, exact for sizes of this order; past it a
/// small row's size could lose bits that shifting back does not restore.
const SHIFTED_ESTIMATE_MAX: f32 = 1_048_576.0;

/// One sorted chunk of overridden row deltas (`row_size(r) - estimated`).
#[derive(Debug, Clone)]
struct DeltaBlock {
    /// Strictly increasing `(row, delta)` entries with `delta != 0.0`.
    entries: Vec<(u32, f64)>,
    /// Sum of `delta` in [`Self::entries`].
    sum: f64,
}

/// Two-level sparse prefix-sum index over overridden row deltas.
///
/// Unmeasured rows (and measured rows matching `estimated`) store nothing, so
/// an unmeasured 1,000,000-row list allocates zero bytes and answers prefix
/// and offset queries in O(1). With `M` overridden rows, updates and queries
/// run in O(log(M / B) + B) with `B = 64` even under reverse-order insertion.
#[derive(Debug, Default, Clone)]
struct SparseRowDeltas {
    blocks: Vec<DeltaBlock>,
    /// `block_prefix[b]` = sum of `blocks[0..b].sum`, length `blocks.len() + 1`
    /// when non-empty.
    block_prefix: Vec<f64>,
}

impl SparseRowDeltas {
    fn clear(&mut self) {
        self.blocks.clear();
        self.block_prefix.clear();
    }

    fn total_delta(&self) -> f64 {
        self.block_prefix.last().copied().unwrap_or(0.0)
    }

    /// How many rows are overridden.
    fn len(&self) -> usize {
        self.blocks.iter().map(|b| b.entries.len()).sum()
    }

    /// Sum of deltas for all overridden rows `< row`.
    fn prefix_delta(&self, row: u32) -> f64 {
        if self.blocks.is_empty() {
            return 0.0;
        }
        let b = self.blocks.partition_point(|blk| blk.entries[0].0 < row);
        if b == 0 {
            return 0.0;
        }
        let prev = b - 1;
        if self.blocks[prev].entries.last().unwrap().0 < row {
            return self.block_prefix[b];
        }
        let mut sum = self.block_prefix[prev];
        for &(r, delta) in &self.blocks[prev].entries {
            if r >= row {
                break;
            }
            sum += delta;
        }
        sum
    }

    /// Sets row `row`'s delta (`0.0` removes the override).
    fn set(&mut self, row: u32, delta: f64) {
        if self.blocks.is_empty() {
            if delta == 0.0 {
                return;
            }
            self.blocks.push(DeltaBlock {
                entries: vec![(row, delta)],
                sum: delta,
            });
            self.block_prefix.push(0.0);
            self.block_prefix.push(delta);
            return;
        }
        let b = self
            .blocks
            .partition_point(|blk| blk.entries[0].0 <= row)
            .saturating_sub(1);
        match self.blocks[b].entries.binary_search_by_key(&row, |e| e.0) {
            Ok(idx) => {
                if delta == 0.0 {
                    self.blocks[b].entries.remove(idx);
                    if self.blocks[b].entries.is_empty() {
                        self.blocks.remove(b);
                    } else {
                        self.blocks[b].sum = self.blocks[b].entries.iter().map(|e| e.1).sum();
                    }
                } else {
                    self.blocks[b].entries[idx].1 = delta;
                    self.blocks[b].sum = self.blocks[b].entries.iter().map(|e| e.1).sum();
                }
                self.recompute_block_prefix(b);
            }
            Err(idx) => {
                if delta == 0.0 {
                    return;
                }
                self.blocks[b].entries.insert(idx, (row, delta));
                if self.blocks[b].entries.len() > DELTA_BLOCK_MAX {
                    let mid = self.blocks[b].entries.len() / 2;
                    let right_entries = self.blocks[b].entries.split_off(mid);
                    let right_sum = right_entries.iter().map(|e| e.1).sum();
                    self.blocks[b].sum = self.blocks[b].entries.iter().map(|e| e.1).sum();
                    self.blocks.insert(
                        b + 1,
                        DeltaBlock {
                            entries: right_entries,
                            sum: right_sum,
                        },
                    );
                } else {
                    self.blocks[b].sum = self.blocks[b].entries.iter().map(|e| e.1).sum();
                }
                self.recompute_block_prefix(b);
            }
        }
    }

    /// Drops all overridden rows `>= row_count`.
    fn truncate(&mut self, row_count: u32) {
        while let Some(last) = self.blocks.last() {
            if last.entries[0].0 >= row_count {
                self.blocks.pop();
            } else {
                break;
            }
        }
        if let Some(last) = self.blocks.last_mut() {
            let keep = last.entries.partition_point(|&(r, _)| r < row_count);
            if keep < last.entries.len() {
                last.entries.truncate(keep);
                last.sum = last.entries.iter().map(|e| e.1).sum();
            }
        }
        let from = self.blocks.len().saturating_sub(1);
        self.recompute_block_prefix(from);
    }

    /// Rebuilds from a strictly increasing sequence of `(row, delta)`.
    fn rebuild_from_sorted(&mut self, iter: impl Iterator<Item = (u32, f64)>) {
        self.clear();
        let mut cur_entries: Vec<(u32, f64)> = Vec::new();
        let mut cur_sum = 0.0;
        let mut total = 0.0;
        for (row, delta) in iter {
            if delta == 0.0 {
                continue;
            }
            if cur_entries.len() == DELTA_BLOCK_FILL {
                if self.block_prefix.is_empty() {
                    self.block_prefix.push(0.0);
                }
                total += cur_sum;
                self.block_prefix.push(total);
                self.blocks.push(DeltaBlock {
                    entries: std::mem::take(&mut cur_entries),
                    sum: cur_sum,
                });
                cur_sum = 0.0;
            }
            if cur_entries.is_empty() {
                cur_entries.reserve(DELTA_BLOCK_FILL);
            }
            cur_entries.push((row, delta));
            cur_sum += delta;
        }
        if !cur_entries.is_empty() {
            if self.block_prefix.is_empty() {
                self.block_prefix.push(0.0);
            }
            total += cur_sum;
            self.block_prefix.push(total);
            self.blocks.push(DeltaBlock {
                entries: cur_entries,
                sum: cur_sum,
            });
        }
    }

    fn recompute_block_prefix(&mut self, from: usize) {
        if self.blocks.is_empty() {
            self.block_prefix.clear();
            return;
        }
        self.block_prefix.resize(self.blocks.len() + 1, 0.0);
        self.block_prefix[0] = 0.0;
        let from = from.min(self.blocks.len());
        let mut acc = self.block_prefix[from];
        for b in from..self.blocks.len() {
            acc += self.blocks[b].sum;
            self.block_prefix[b + 1] = acc;
        }
    }

    /// Adds `by` to the delta of every overridden row, in place. A row it
    /// brings to `0.0` is no longer overridden.
    fn shift(&mut self, by: f64) {
        self.blocks.retain_mut(|block| {
            let mut sum = 0.0;
            block.entries.retain_mut(|(_, delta)| {
                *delta += by;
                sum += *delta;
                *delta != 0.0
            });
            block.sum = sum;
            !block.entries.is_empty()
        });
        self.recompute_block_prefix(0);
    }

    /// Largest row `r` in `0..row_count` with `prefix(r) <= y`, or `0` when
    /// `row_count == 0` or `!(y >= 0.0)`.
    fn find(&self, y: f64, row_count: u32, base: f64) -> u32 {
        if row_count == 0 || y.is_nan() || y < 0.0 {
            return 0;
        }
        if self.blocks.is_empty() {
            return find_in_uniform_span(y, 0, row_count, 0.0, base);
        }
        let mut lo = 0usize;
        let mut hi = self.blocks.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let first_row = self.blocks[mid].entries[0].0;
            if first_row as f64 * base + self.block_prefix[mid] <= y {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let b = lo;
        if b == 0 {
            let upper = self.blocks[0].entries[0].0;
            return find_in_uniform_span(y, 0, upper, 0.0, base);
        }
        let prev_blk = b - 1;
        let mut pd = self.block_prefix[prev_blk];
        let mut prev_row = 0u32;
        let mut upper = if b < self.blocks.len() {
            self.blocks[b].entries[0].0
        } else {
            row_count
        };
        for &(row, delta) in &self.blocks[prev_blk].entries {
            if row as f64 * base + pd > y {
                upper = row;
                break;
            }
            prev_row = row;
            pd += delta;
        }
        let lower = prev_row + 1;
        if lower >= upper || lower as f64 * base + pd > y {
            return prev_row;
        }
        find_in_uniform_span(y, lower, upper, pd, base)
    }

    #[cfg(test)]
    fn heap_bytes(&self) -> usize {
        self.blocks.capacity() * std::mem::size_of::<DeltaBlock>()
            + self.block_prefix.capacity() * std::mem::size_of::<f64>()
            + self
                .blocks
                .iter()
                .map(|b| b.entries.capacity() * std::mem::size_of::<(u32, f64)>())
                .sum::<usize>()
    }
}

/// Largest `r` in `lower..upper` with `r as f64 * base + pd <= y`, verified
/// directly against the prefix formula so floating-point division rounding
/// cannot cause an off-by-one.
fn find_in_uniform_span(y: f64, lower: u32, upper: u32, pd: f64, base: f64) -> u32 {
    debug_assert!(lower < upper);
    let max_r = upper - 1;
    if base <= 0.0 {
        return max_r;
    }
    let est = ((y - pd) / base).floor();
    let mut r = if est <= lower as f64 {
        lower
    } else if est >= max_r as f64 {
        max_r
    } else {
        est as u32
    };
    while r < max_r && (r + 1) as f64 * base + pd <= y {
        r += 1;
    }
    while r > lower && r as f64 * base + pd > y {
        r -= 1;
    }
    r
}

/// Sparse measured item sizes and per-row prefix-delta index.
#[derive(Debug, Default, Clone)]
struct SparseSizes {
    /// Measured main-axis sizes of items; unmeasured items are absent.
    items: BTreeMap<u32, f32>,
    /// Row deltas (`row_size(r) - estimated`) for rows differing from `estimated`.
    row_deltas: SparseRowDeltas,
}

impl SparseSizes {
    fn clear(&mut self) {
        self.items.clear();
        self.row_deltas.clear();
    }
}

/// How far beyond the viewport cells are kept rendered, in viewports.
const OVERSCAN: f32 = 1.0;
/// The most overscan on each side, in points. A tall desktop list (a 4K
/// window, a zoomed-out table) would otherwise keep two more full
/// viewports of rows mounted, tripling the native layers of a dense table
/// (#5523), while a fling's next frames only reach [`URGENT_STEPS`] steps
/// ahead. Phone and ordinary window lists are shorter and keep a full
/// viewport.
const MAX_OVERSCAN: f32 = 1000.0;
/// The native views a list keeps in its overscan on each side: rows that
/// cost more views per point than this over [`MAX_OVERSCAN`] get less
/// overscan ([`ListState::update_cost`]). Rows of a few views (a text, an
/// icon, a button) stay well under it and keep the whole cap; a dense
/// table's rows of dozens of views get about [`MIN_OVERSCAN`], which keeps
/// a third fewer layers mounted for a few percent more binding (#6022).
const OVERSCAN_VIEWS: f32 = 512.0;
/// The least overscan costly rows bring the cap down to: what a fling's
/// next [`URGENT_STEPS`] frames reach at 50 pt a frame, so its rows are
/// bound before they show.
const MIN_OVERSCAN: f32 = 200.0;
/// How many of the scroll's recent steps ahead of the viewport bind with
/// the window, not paced: the rows a commit binds show a frame after the
/// report at best (the engine's turn, then the main thread's), two or three
/// when either is busy, and a fling's steps grow and come unevenly (wheel
/// notches, touchpad events bunched into frames). Rows enter this span a
/// step's worth per frame however long it is, so a longer one costs only
/// when a scroll speeds up.
const URGENT_STEPS: f32 = 4.0;
/// What the step [`ListState::urgent_span`] reads keeps of a longer one
/// before it, per report, while the scroll goes the same way: one slow
/// frame between fast ones does not shrink the span.
const LEAD_DECAY: f32 = 0.75;
/// Default `loadMoreThreshold`, in viewports.
const END_THRESHOLD: f32 = 1.0;
/// Default `loadMoreAtStartThreshold`, in viewports.
const START_THRESHOLD: f32 = 1.0;
/// How many rows past the render window `onPrefetch` reports.
const PREFETCH_LOOKAHEAD: u32 = 6;
/// With `maintainVisibleContentPosition={{ animated }}`: how far the end
/// must move away at once, in viewports, for the list to animate there
/// rather than jump. Text streaming into the last row moves it a line or
/// two per commit and keeps following at once: an animation restarted on
/// every commit would lag behind it.
const ANIMATED_FOLLOW_STEP: f32 = 0.25;

/// Which of a list's load-more events a window update raises
/// ([`ListState::update_window`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Edges {
    /// `onLoadMore`: the end came near.
    pub(super) end: bool,
    /// `onLoadMoreAtStart`: the start came near.
    pub(super) start: bool,
}

/// A recycling slot: one cell node, bound to at most one item.
#[derive(Debug, Clone, Copy)]
pub(super) struct Slot {
    /// Cell node key (`u32::MAX` until the runtime created the cell).
    pub(super) cell: u32,
    /// Item this slot is assigned to.
    pub(super) index: Option<u32>,
    /// Item the cell's content currently shows (confirmed by the runtime).
    pub(super) rendered: Option<u32>,
    /// Item the runtime was last asked to show in this slot (its cell's
    /// index); `None` before the first request or when that item is gone.
    pub(super) requested: Option<u32>,
    /// Item the cell's frame was last placed for: a cell placed for
    /// another one appears there rather than moving from that row's place
    /// under a layout animation (`core/list_motion.rs`).
    pub(super) placed: Option<u32>,
    /// The cell's content was bound to an item that went, and the item now
    /// at its index is another cell's (or there is none): it shows nothing
    /// (its list let its content go), or the item that went. Such a cell
    /// is the first a new item takes
    /// ([`ListState::adopt_orphans`]).
    pub(super) stale: bool,
    /// Native views in its cell when it was last laid out (0 before):
    /// what its row costs ([`ListState::update_cost`]).
    pub(super) views: u32,
}

impl Slot {
    /// True when the cell shows its assigned item, so its size and
    /// position belong to that item.
    pub(super) fn ready(&self) -> Option<u32> {
        match (self.index, self.rendered) {
            (Some(i), Some(r)) if i == r && self.cell != u32::MAX => Some(i),
            _ => None,
        }
    }
}

/// A non-recycled cell: the header, footer or empty placeholder.
#[derive(Debug, Clone, Copy)]
pub(super) struct Extra {
    /// Cell node key, or `u32::MAX`.
    pub(super) cell: u32,
    /// Measured main-axis size (0 until measured).
    pub(super) size: f32,
}

impl Extra {
    const NONE: Self = Self {
        cell: u32::MAX,
        size: 0.0,
    };

    fn present(&self) -> bool {
        self.cell != u32::MAX
    }
}

/// Which extra cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExtraKind {
    Header = 0,
    Footer = 1,
    Empty = 2,
}

/// Where the blocks of a list's content start, in natural coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Blocks {
    pub(super) header: f32,
    /// The first item row (or the empty placeholder).
    pub(super) body: f32,
    pub(super) footer: f32,
    /// Content length: everything plus the end padding.
    pub(super) total: f32,
}

/// A scroll the core asked the platform for, not yet reflected in the
/// offsets it reports.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum PendingScroll {
    By(f32),
    To { offset: f32, animated: bool },
}

/// Records an issued scroll, dropping earlier entries it makes redundant:
/// an instant `To` supersedes all earlier pending scrolls in both `replay` and
/// `replay_shown`, and consecutive animated `To` entries collapse to the
/// latest target/sequence so platforms omitting no-op scroll events cannot
/// grow `pending` unboundedly.
pub(super) fn push_pending(
    pending: &mut Vec<(u32, PendingScroll)>,
    issued: u32,
    scroll: PendingScroll,
) {
    match scroll {
        PendingScroll::To {
            animated: false, ..
        } => pending.clear(),
        PendingScroll::To { animated: true, .. } => {
            if matches!(
                pending.last(),
                Some((_, PendingScroll::To { animated: true, .. }))
            ) {
                pending.pop();
            }
        }
        PendingScroll::By(_) => {}
    }
    pending.push((issued, scroll));
}

/// Where the platform's reported `offset` ends up once the `pending`
/// scrolls (issued, not applied yet) are applied.
pub(super) fn replay(offset: f32, pending: &[(u32, PendingScroll)]) -> f32 {
    let mut at = offset;
    for &(_, scroll) in pending {
        match scroll {
            PendingScroll::By(d) => at += d,
            PendingScroll::To { offset: to, .. } => at = to,
        }
    }
    at
}

/// Where the platform's reported `offset` shows the content once the
/// instant `pending` scrolls are applied with the batch. An animated
/// `ScrollTo` not applied yet has not moved the content: its movement is
/// the offsets the platform reports while it runs.
pub(super) fn replay_shown(offset: f32, pending: &[(u32, PendingScroll)]) -> f32 {
    let mut at = offset;
    for &(_, scroll) in pending {
        match scroll {
            PendingScroll::By(d) => at += d,
            PendingScroll::To {
                offset: to,
                animated: false,
            } => at = to,
            PendingScroll::To { animated: true, .. } => {}
        }
    }
    at
}

/// Like [`replay`], clamping to `limits` when replaying an instant `By` or
/// `To` so stale reports combined with pending shifts cannot overshoot valid
/// scroll bounds, while leaving rubber-band overscroll untouched when no
/// shift is replayed.
pub(super) fn replay_clamped(
    offset: f32,
    pending: &[(u32, PendingScroll)],
    limits: Option<(f32, f32)>,
) -> f32 {
    let at = replay_shown(offset, pending);
    if let Some((min, max)) = limits
        && pending
            .iter()
            .any(|(_, s)| !matches!(s, PendingScroll::To { animated: true, .. }))
    {
        at.clamp(min, max)
    } else {
        at
    }
}

/// The step [`ListState::urgent_span`] reads after the platform reported a
/// move of `step` (natural coordinates): the move itself, unless a longer
/// recent one in the same direction outlasts it, decayed by [`LEAD_DECAY`].
/// A jump (longer than the viewport) is not kept: the steps after it bind
/// ahead again at once.
fn next_lead(lead: f32, step: f32, viewport: f32) -> f32 {
    let kept = lead.abs() * LEAD_DECAY;
    if step.signum() == lead.signum() && lead.abs() <= viewport && kept > step.abs() {
        lead.signum() * kept
    } else {
        step
    }
}

/// The view a `viewport="parent"` list is virtualized against: the
/// nearest scroll view around it on its axis, or the root view it is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Outer {
    /// The view's node key.
    pub(super) view: u32,
    /// It scrolls (a scroll view or a list); a root view does not.
    pub(super) scrolls: bool,
    /// Views between the list and it: lists nearer theirs are updated
    /// first, so a list in a cell of another sees the cell placed.
    pub(super) depth: u32,
}

/// What parent mode turns off ([`ListState::set_parent`]), kept to give
/// back.
#[derive(Debug)]
struct SetAside {
    inverted: bool,
    follow_end: Option<f32>,
    alignment: ListAlignment,
}

/// Props a list in its parent's viewport ignores, each warned of once.
pub(super) mod ignored {
    pub(crate) const INVERTED: u16 = 1 << 0;
    pub(crate) const FOLLOW_END: u16 = 1 << 1;
    pub(crate) const ALIGNMENT: u16 = 1 << 2;
    pub(crate) const ON_SCROLL: u16 = 1 << 3;
    pub(crate) const SCROLL_VALUE: u16 = 1 << 4;
    pub(crate) const REFRESH: u16 = 1 << 5;
    pub(crate) const BEHAVIOR: u16 = 1 << 6;
    pub(crate) const SCROLLBAR: u16 = 1 << 7;
    /// `viewport` changed after the list was made.
    pub(crate) const VIEWPORT: u16 = 1 << 8;
}

/// What a list scroll command asked to show: kept after the command, so
/// the offset follows the target while the cells around it are measured
/// (estimated sizes put the first offset off).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum PinTarget {
    /// `scrollToEnd`.
    End,
    /// `scrollToIndex`.
    Index {
        index: u32,
        view_position: f32,
        view_offset: f32,
    },
}

/// A pinned scroll target and the offset the list was last sent to for
/// it.
#[derive(Debug, Clone)]
enum Pin {
    Reading {
        point: SourcePoint,
        /// The shaped line's position in the viewport, including partial lines.
        line: f32,
        /// The expected offset, including corrections not yet reported applied.
        at: f32,
    },
    WaitingForIdle {
        target: PinTarget,
        animated: bool,
    },
    Following {
        target: PinTarget,
        at: f32,
        /// An animated scroll the platform has not finished: the pin follows
        /// by retargeting it, and the user moving away is only noticed once
        /// it landed.
        animating: bool,
        automatic: bool,
        nearest: f32,
    },
}

/// How a pinned list follows its target (`ListState::follow_pin`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Follow {
    /// Already there.
    Stay,
    /// Scroll by this much now (with the anchoring `ScrollBy`).
    By(f32),
    /// Start or retarget a scroll to this offset.
    To { offset: f32, animated: bool },
}

/// How far a reported offset may be from a pinned one and still count as
/// the same (platforms round offsets to pixels: the offset a scroll starts
/// from and the one reported after it, a pixel each).
const PIN_SLACK: f32 = 2.0;

/// Who holds the scroll of a list that follows its end
/// ([`ListState::watches_scroll_ownership`]), driven by the scroll
/// lifecycle events the platforms already send (`onScrollDragStart` and
/// its kin): while the user owns it, `anchor_end` keeps the list's place
/// against the growing end.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScrollOwnership {
    /// Nobody holds it: `anchor_end` may follow the end.
    #[default]
    Idle,
    /// An active drag (`onScrollDragStart` to `onScrollDragEnd`): never
    /// times out — a finger can rest without moving.
    Dragging,
    /// Released or gliding (`onScrollDragEnd`, `onMomentumStart`), not yet
    /// at rest (`onScrollEnd`): a release that went straight to `Idle`
    /// would reopen the follow during the platform's own momentum and
    /// bounce, yanking the list on the very next growth. Heals to `Idle`
    /// after [`SETTLE_QUIET`] without an offset change or a lifecycle
    /// event, so a `ScrollEnd` a platform never sends (or one lost under
    /// a settled view) cannot hold the list forever.
    Settling(crate::time::Instant),
}

/// How long `Settling` waits without motion before the list takes the
/// scroll back.
const SETTLE_QUIET: std::time::Duration = std::time::Duration::from_millis(500);

/// The scroll lifecycle events a list following its end listens to
/// internally (`Node::mounted_events` adds them to its mask;
/// `MomentumEnd` needs no state of its own — `ScrollEnd` marks rest).
pub(super) const SCROLL_OWNERSHIP_EVENTS: [EventKind; 4] = [
    EventKind::ScrollDragStart,
    EventKind::ScrollDragEnd,
    EventKind::MomentumStart,
    EventKind::ScrollEnd,
];

/// A sticky cell's range of travel, as scroll offsets along the main axis:
/// from `start` it moves with the scroll offset, as far as `end`. From where
/// the cell is laid out it moves `offset - start`, clamped between 0 and
/// `end - start`; a `bottom` / `right` inset's range runs backwards, so it
/// is clamped between `end - start` and 0. Without a sticky offset, `start`
/// is that position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct StickyRange {
    pub(super) cell: u32,
    pub(super) start: f32,
    pub(super) end: f32,
    /// An animated value it sticks further from the viewport's start by.
    pub(super) offset: Option<crate::animation::NodeId>,
    /// Pinned to the viewport on both axes (a built-in scroll bar).
    pub(super) pinned: bool,
}

#[derive(Debug)]
pub(super) struct ListState {
    pub(super) count: u32,
    estimated: f32,
    /// Items per row (`numColumns`).
    pub(super) columns: u32,
    /// Measured main-axis item sizes and sparse row-delta prefix index.
    sizes: SparseSizes,
    pub(super) slots: Vec<Slot>,
    by_index: FxHashMap<u32, u32>,
    free: Vec<u32>,
    pub(super) extras: [Extra; 3],
    /// Padding and gaps: `contentStyle`, else `contentClass`'s.
    pub(super) content: ListContentStyle,
    /// `contentStyle` as set.
    content_style: ListContentStyle,
    /// What `contentClass` sets.
    content_class: ListContentStyle,
    pub(super) horizontal: bool,
    /// Shown mirrored (a horizontal list right to left): laid out left to
    /// right, so the content's left padding is its main axis' end.
    pub(super) mirrored: bool,
    pub(super) inverted: bool,
    /// `maintainVisibleContentPosition`'s `autoscrollToBottomThreshold`:
    /// a list that is not inverted follows the end of its content while
    /// it is within this distance of it.
    pub(super) follow_end: Option<f32>,
    /// `maintainVisibleContentPosition`'s `animated`: with `follow_end`, an
    /// end that moves away by [`ANIMATED_FOLLOW_STEP`] or more at once is
    /// followed by an animated scroll pinned to the end.
    follow_end_animated: bool,
    /// [`ListState::anchor_end`] left a large step of the end to an
    /// animated scroll the core sends ([`ListState::take_animated_end`]).
    animated_end: bool,
    /// The list's own size changed since [`ListState::anchor_end`] last ran:
    /// its rows reflowed, so the end it moved to is not content growing.
    pub(super) resized: bool,
    /// The list's viewport grew since [`ListState::anchor_end`] last
    /// anchored the end: the platform clamps to an end that came nearer.
    pub(super) grew: bool,
    /// Where the list rests ([`ListAlignment`]; an inverted list ignores it).
    pub(super) alignment: ListAlignment,
    /// `stickyHeaderIndices`, sorted.
    pub(super) sticky: Vec<u32>,
    /// Items kept rendered wherever they are (`Core::sync_kept`): those
    /// holding the keyboard focus, an open overlay or an end of a text
    /// selection, which must outlive scrolling away.
    kept: Vec<u32>,
    /// `stickyHeaderOffset`: sticky items stick this far from the
    /// viewport's start.
    sticky_offset: f32,
    /// `stickyHeaderOffset` as an animated value: added to `sticky_offset`
    /// by the platforms as they pin (a header that moves).
    sticky_node: Option<crate::animation::NodeId>,
    /// Sticky ranges last sent to the platform.
    pub(super) sent_sticky: Vec<StickyRange>,
    pub(super) viewability: Viewability,
    /// Last reported viewable items (`first..=last`).
    pub(super) viewable: Option<(u32, u32)>,
    /// `loadMoreThreshold`, in viewports.
    pub(super) end_threshold: f32,
    /// A row grows under a scoped layout animation in this commit
    /// ([`ListState::anchor_end`] does not follow the end it moves).
    pub(super) revealing: bool,
    /// `loadMoreAtStartThreshold`, in viewports.
    pub(super) start_threshold: f32,
    /// The most overscan on each side, in points: [`MAX_OVERSCAN`], less
    /// for costly rows ([`Self::update_cost`]).
    max_overscan: f32,
    /// A cell was laid out since [`Self::update_cost`] last costed the
    /// rows.
    cost_stale: bool,
    /// The core binds and lays out this list's cells itself, in the rounds
    /// of one commit (a Rust component's list): its first window binds the
    /// viewport, and the overscan the next round, within the cap the
    /// viewport's rows set ([`Self::windowed`]).
    pub(super) cost_first: bool,
    /// The list worked out a window, or had no rows. Only its first window
    /// holds: one that opened empty binds rows that come later as before.
    windowed: bool,
    /// The lookahead `onPrefetch` last covered (items `first..=last`); `None`
    /// after a change of the items that moves or replaces rows, which starts
    /// over.
    prefetched: Option<(u32, u32)>,
    /// Main-axis offset the list's window is at, in content coordinates:
    /// the platform's reports, the jumps the core sent at once, and the
    /// targets its pending scrolls replay over reports that predate them.
    /// During an animated scroll this can be where the animation goes
    /// before the platform gets there; what the content shows meanwhile is
    /// `Core::content_offset`'s.
    pub(super) offset: f32,
    /// Main-axis size of the list viewport (from layout).
    pub(super) viewport: f32,
    /// The border before the content of a list that scrolls itself, along
    /// the main axis ([`Core::list_border`]): its lengths and offsets here
    /// are inside its borders, its cells' frames count from their outside.
    ///
    /// [`Core::list_border`]: super::Core::list_border
    pub(super) border_start: f32,
    /// The list's `contentInset` along the main axis (leading, trailing):
    /// its offsets run from `-leading` to the content's end plus
    /// `trailing`, as the platforms scroll it.
    pub(super) inset: (f32, f32),
    /// Window, bindings or positions need recomputing.
    pub(super) dirty: bool,
    /// Cross-axis size the cells were last laid out at.
    pub(super) cells_cross: f32,
    load_more_at: Option<u32>,
    /// The count `onLoadMoreAtStart` last fired at while the viewport has
    /// stayed near the start; cleared when it leaves.
    load_more_at_start: Option<u32>,
    /// The list listens to `onLoadMoreAtStart`: an inverted one keeps its
    /// visible rows in place when scrolled away from its start, so the
    /// pages it loads there arrive out of sight (`keeps_visible_rows`).
    pub(super) loads_at_start: bool,
    /// The user or a scroll command moved the list: until then the start
    /// it opens at is not an approach (`onLoadMoreAtStart`).
    moved_by_scroll: bool,
    /// `content_len - viewport` when the offset was last anchored
    /// (inverted, bottom-aligned or following the end), or NaN until then.
    anchored_end: f32,
    /// Who holds the scroll while the list follows its end: a held drag
    /// or a settling glide keeps its place against the growing end.
    ownership: ScrollOwnership,
    /// What this layout's measurements asked to scroll so far (the `kept`
    /// that `anchor_end` gets), not yet in `offset`.
    measured_scroll: f32,
    /// Corrections made by descendants before their enclosing cells are remeasured.
    descendant_anchors: Vec<(u32, f32)>,
    /// Scrolls issued to the platform (`ScrollBy` items and `ScrollTo`
    /// commands); platforms count the ones they applied.
    issued: u32,
    /// Issued scrolls by number, oldest first, until a report shows them
    /// applied.
    pending: Vec<(u32, PendingScroll)>,
    /// Cells whose item moved to another index (a splice): the runtime
    /// learns their new index with the next bindings.
    moved: Vec<(u32, u32)>,
    /// The items changed (a splice, a new count) since the core last
    /// hid the cells without an item: the rows those show may be gone.
    pub(super) items_changed: bool,
    /// Binds of overscan cells wait for the engine's budget
    /// ([`Self::take_paced`]); the rest bind with the window.
    pub(super) paced: bool,
    /// The scroll step the platform reported last, in natural coordinates
    /// (its sign is the scroll direction), or a longer recent one in the
    /// same direction, decayed ([`LEAD_DECAY`]). The core's own moves
    /// (anchoring a splice, measured rows, following a pin) are not steps.
    lead: f32,
    /// Scroll that keeps the visible content in place after a splice or a
    /// change of columns.
    splice_anchor: f32,
    /// The item the last change of the items kept in place, until the user
    /// or the app scrolls: rows that change put above it in the viewport show with
    /// estimated sizes, and measuring them keeps it in place too
    /// ([`Self::above_kept_item`]).
    kept_item: Option<u32>,
    /// The target of the last scroll command, until it is reached with
    /// measured cells or the user scrolls away.
    pin: Option<Pin>,
    /// Source addressing of the current native projection, including unbound rows.
    pub(super) source_rows: Option<std::sync::Arc<crate::ListSourceRows>>,
    /// A parent-viewport list changed its item offsets or ready cells since its
    /// outer reader last settled.
    pub(super) parent_offsets_changed: bool,
    /// Native interaction tracking stays enabled after an automatic request.
    pub(super) automatic: bool,
    /// A direct native snapshot, unknown until the initial TrackStates report.
    interaction: Option<u16>,
    /// The list's queued document keys, by their place among its commands.
    /// A relative key before the next update takes them back.
    pub(super) key_scrolls: Vec<u32>,
    /// The item the last change of columns kept at the top: while its row
    /// is still the first visible one, the next change keeps it rather than
    /// the row's first item, so resizing back and forth does not drift.
    columns_anchor: Option<u32>,
    /// `viewport="parent"`: virtualized against the view around it.
    pub(super) parent: bool,
    /// The parent mode's view, once found.
    pub(super) outer: Option<Outer>,
    /// A containing list already anchors the entire row above its viewport.
    pub(super) outer_anchors: bool,
    /// Parent mode: where the list's content starts in its view's content
    /// (NaN until placed).
    outer_start: f32,
    /// Parent mode: the list offsets its view can scroll to.
    limits: (f32, f32),
    /// Parent mode: the spacer that gives the list its length in layout,
    /// and the length it was given.
    pub(super) spacer: Option<(taffy::NodeId, f32)>,
    /// What parent mode turned off (`inverted`, `follow_end`), given back
    /// if the list goes back to its own scroll view before it is made.
    set_aside: Option<Box<SetAside>>,
    /// Ignored props set ([`ignored`] bits), and those already warned of.
    pub(super) ignored: u16,
    pub(super) warned: u16,
    /// Last laid-out content size computed for `onContentSizeChange`.
    pub(super) content_size: Option<Size<Points>>,
    /// Last size `onContentSizeChange` reported.
    pub(super) reported_content_size: Option<Size<Points>>,
}

impl ListState {
    pub(super) fn new() -> Self {
        Self {
            count: 0,
            estimated: 50.0,
            columns: 1,
            sizes: SparseSizes::default(),
            slots: Vec::new(),
            by_index: FxHashMap::default(),
            free: Vec::new(),
            extras: [Extra::NONE; 3],
            mirrored: false,
            content: ListContentStyle::default(),
            content_style: ListContentStyle::default(),
            content_class: ListContentStyle::default(),
            horizontal: false,
            inverted: false,
            follow_end: None,
            follow_end_animated: false,
            animated_end: false,
            alignment: ListAlignment::Top,
            sticky: Vec::new(),
            kept: Vec::new(),
            sticky_offset: 0.0,
            sticky_node: None,
            sent_sticky: Vec::new(),
            viewability: Viewability::default(),
            viewable: None,
            end_threshold: END_THRESHOLD,
            revealing: false,
            resized: false,
            grew: false,
            start_threshold: START_THRESHOLD,
            max_overscan: MAX_OVERSCAN,
            cost_stale: false,
            cost_first: false,
            windowed: false,
            prefetched: None,
            offset: 0.0,
            viewport: 0.0,
            border_start: 0.0,
            inset: (0.0, 0.0),
            dirty: true,
            cells_cross: f32::NAN,
            load_more_at: None,
            load_more_at_start: None,
            loads_at_start: false,
            moved_by_scroll: false,
            anchored_end: f32::NAN,
            ownership: ScrollOwnership::Idle,
            measured_scroll: 0.0,
            descendant_anchors: Vec::new(),
            issued: 0,
            pending: Vec::new(),
            moved: Vec::new(),
            items_changed: false,
            paced: false,
            lead: 0.0,
            splice_anchor: 0.0,
            kept_item: None,
            pin: None,
            source_rows: None,
            parent_offsets_changed: false,
            automatic: false,
            interaction: None,
            key_scrolls: Vec::new(),
            columns_anchor: None,
            parent: false,
            outer: None,
            outer_anchors: false,
            outer_start: f32::NAN,
            limits: (0.0, 0.0),
            spacer: None,
            set_aside: None,
            ignored: 0,
            warned: 0,
            content_size: None,
            reported_content_size: None,
        }
    }

    /// Switches to (or from) virtualizing against the view around the
    /// list. What needs a scroll view of its own is turned off and noted
    /// as ignored.
    pub(super) fn set_parent(&mut self, parent: bool) {
        if parent == self.parent {
            return;
        }
        self.parent = parent;
        self.outer = None;
        self.outer_anchors = false;
        self.outer_start = f32::NAN;
        self.pin = None;
        self.dirty = true;
        self.anchored_end = f32::NAN;
        self.ownership = ScrollOwnership::Idle;
        if parent {
            let set_aside = SetAside {
                inverted: std::mem::take(&mut self.inverted),
                follow_end: self.follow_end.take(),
                alignment: std::mem::take(&mut self.alignment),
            };
            if set_aside.inverted {
                self.ignored |= ignored::INVERTED;
            }
            if set_aside.follow_end.is_some() {
                self.ignored |= ignored::FOLLOW_END;
            }
            if set_aside.alignment != ListAlignment::Top {
                self.ignored |= ignored::ALIGNMENT;
            }
            self.set_aside = Some(Box::new(set_aside));
        } else if let Some(set_aside) = self.set_aside.take() {
            let SetAside {
                inverted,
                follow_end,
                alignment,
            } = *set_aside;
            self.inverted = inverted;
            self.follow_end = follow_end;
            self.alignment = alignment;
        }
    }

    /// Parent mode: the list starts at `start` of its view's content, the
    /// view is at `offset` with a viewport of `viewport`, and scrolls as
    /// far as `max`; `settled`: none of the scrolls the core issued to it
    /// is pending. Returns whether the list's window moved.
    pub(super) fn set_outer(
        &mut self,
        start: f32,
        offset: f32,
        viewport: f32,
        min: f32,
        max: f32,
        settled: bool,
    ) -> bool {
        let shift = start - self.outer_start;
        if shift != 0.0
            && !shift.is_nan()
            && let Some(Pin::Following { at, .. } | Pin::Reading { at, .. }) = &mut self.pin
        {
            // What moved the list in its view is no scroll of the user's.
            *at -= shift;
        }
        self.outer_start = start;
        self.limits = (min - start, (max - start).max(min - start));
        let resized = viewport != self.viewport;
        self.viewport = viewport;
        let before = self.offset;
        self.moved_to(offset - start, settled);
        resized || before != self.offset
    }

    /// `offset` within the offsets the list can be scrolled to.
    pub(super) fn clamped(&self, offset: f32) -> f32 {
        let (min, max) = self.offset_limits();
        offset.clamp(min, max)
    }

    /// The offsets the list can be scrolled to: its own content's, or in
    /// parent mode its view's, in the list's coordinates.
    pub(super) fn offset_limits(&self) -> (f32, f32) {
        if self.parent {
            self.limits
        } else {
            (-self.inset.0, self.own_end())
        }
    }

    /// The end of a list in its own scroll view: the content's end plus
    /// the trailing inset, at the viewport's end; content too short to
    /// scroll rests at its start, under the leading inset.
    fn own_end(&self) -> f32 {
        (self.content_len() + self.inset.1 - self.viewport).max(-self.inset.0)
    }

    /// The items changed: `removed` items at `at` were replaced by
    /// `inserted` new ones. Measurements and cells follow the items that
    /// stay, and when the change is above the first row that starts in the
    /// viewport of a list scrolled past its start, the visible content
    /// keeps its place ([`Self::reading_anchor`]).
    pub(super) fn splice(&mut self, at: u32, removed: u32, inserted: u32) {
        let at = at.min(self.count);
        let removed = removed.min(self.count - at);
        if removed == 0 && inserted == 0 {
            return;
        }
        self.items_changed = true;
        // Preserve a reading anchor, or an active scroll-to-end pin on a list
        // that follows its end: live streams append rows while initial scrollToEnd
        // measurements are still settling.
        let keep_end_pin = self.follow_end.is_some()
            && matches!(
                self.pin,
                Some(
                    Pin::Following {
                        target: PinTarget::End,
                        ..
                    } | Pin::WaitingForIdle {
                        target: PinTarget::End,
                        ..
                    }
                )
            );
        if !keep_end_pin && !matches!(self.pin, Some(Pin::Reading { .. })) {
            self.pin = None;
        }
        self.parent_offsets_changed |= self.parent;
        let anchor = self
            .reading_anchor()
            .filter(|&(index, _)| index >= at + removed)
            .map(|(index, from_top)| (index - removed + inserted, from_top));
        let natural_before = self.natural_offset();
        let old_count = self.count;
        // Rows replaced or moved: the lookahead starts over. A pure append
        // leaves the rows it named where they were.
        if removed != 0 || at != old_count {
            self.prefetched = None;
        }
        self.count = self.count - removed + inserted;
        if !self.sizes.items.is_empty() {
            if at == 0 && removed == old_count {
                // Full replacement: O(1) clear without rebuilding.
                self.sizes.clear();
            } else if removed == 0 && at == old_count {
                // Pure append at end: existing items stay where they are;
                // in multi-column mode the previous last row may have gained items.
                if self.columns > 1 && old_count > 0 {
                    self.update_row_delta(old_count.div_ceil(self.columns) - 1);
                }
            } else if inserted == 0 && at + removed == old_count {
                // Pure truncate at end: drop only trailing measured entries.
                self.sizes.items.split_off(&at);
                self.sizes.row_deltas.truncate(self.row_count());
                if self.columns > 1 && self.count > 0 {
                    self.update_row_delta(self.row_count() - 1);
                }
            } else {
                // General splice: keep `< at`, drop `[at, at + removed)`, shift `>= at + removed`.
                let tail = self.sizes.items.split_off(&at);
                let removed_end = at + removed;
                for (i, s) in tail {
                    if i >= removed_end {
                        self.sizes.items.insert(i - removed + inserted, s);
                    }
                }
                self.rebuild_offsets();
            }
        }
        self.follow_items(|i: u32| -> Option<u32> {
            if i < at {
                Some(i)
            } else if i >= at + removed {
                Some(i - removed + inserted)
            } else {
                None
            }
        });
        self.dirty = true;
        self.after_items_changed(anchor, natural_before);
    }

    /// The items changed by key ([`ListDiff`]): each item that stays keeps
    /// its measurement and its cell (the content, the state in it, the
    /// focus) wherever it goes, the items it passes too; only new items
    /// need a cell, and only gone ones free theirs. The first visible item
    /// that kept its order keeps its place, from the first row that starts
    /// in the viewport, as for a splice ([`Self::reading_anchor`]): one
    /// that moved away leaves the rows around it where they were. The row
    /// the viewport's start cuts through comes last.
    pub(super) fn reorder(&mut self, diff: &ListDiff) {
        if diff.old_len != self.count {
            // Not a change of these items: all of them are new.
            self.splice(0, self.count, diff.new_len);
            return;
        }
        if let Some((at, removed, inserted)) = diff.as_trivial_splice() {
            self.splice(at, removed, inserted);
            return;
        }
        if (!diff.is_lazy() || diff.middle_min_len() <= 4096)
            && let Some((at, removed, inserted)) = diff.as_splice()
        {
            self.splice(at, removed, inserted);
            return;
        }
        self.items_changed = true;
        self.prefetched = None;
        let keep_end_pin = self.follow_end.is_some()
            && matches!(
                self.pin,
                Some(
                    Pin::Following {
                        target: PinTarget::End,
                        ..
                    } | Pin::WaitingForIdle {
                        target: PinTarget::End,
                        ..
                    }
                )
            );
        if !keep_end_pin {
            self.pin = None;
        }
        self.reorder_sparse(diff);
    }

    /// The first visible item that kept its order, and where it starts in
    /// the viewport ([`Self::reorder`]); `at` gives an old row's new index.
    fn reorder_anchor(
        &self,
        diff: &ListDiff,
        at: impl Fn(u32) -> Option<u32>,
    ) -> Option<(u32, f32)> {
        self.visible_anchor().and_then(|(cut, _)| {
            let (first, _) = self.reading_anchor()?;
            let top = self.natural_offset();
            let bottom = top + self.viewport;
            (first..self.count)
                .take_while(|&i| self.item_at(i) < bottom)
                .chain(cut..first)
                .find_map(|i| Some((diff.stayed(&at, i)?, self.item_at(i) - top)))
        })
    }

    /// [`Self::reorder`] using sparse lookups: only the rows with state here
    /// (a measured size, a cell, kept rendered, the rows the anchor asks
    /// about) need to know where they went; every other row is unmeasured and
    /// has no cell, as a new row is, so it starts as one wherever it went.
    fn reorder_sparse(&mut self, diff: &ListDiff) {
        let mut olds: Vec<u32> = self.sizes.items.keys().copied().collect();
        olds.extend_from_slice(&self.kept);
        for s in &self.slots {
            olds.extend(
                [s.placed, s.index, s.requested, s.rendered]
                    .into_iter()
                    .flatten(),
            );
        }
        // The rows the anchor asks about, and their neighbors.
        if let Some((cut, _)) = self.visible_anchor()
            && let Some((first, _)) = self.reading_anchor()
        {
            let top = self.natural_offset();
            let bottom = top + self.viewport;
            for i in (first..self.count)
                .take_while(|&i| self.item_at(i) < bottom)
                .chain(cut..first)
            {
                olds.extend(
                    [i.wrapping_sub(1), i, i + 1]
                        .into_iter()
                        .filter(|&i| i < self.count),
                );
            }
        }
        olds.sort_unstable();
        olds.dedup();
        let news = diff.new_indices_of(&olds);
        let at = |i: u32| olds.binary_search(&i).ok().and_then(|n| news[n]);
        let anchor = self.reorder_anchor(diff, at);
        let natural_before = self.natural_offset();
        let mut next_items = BTreeMap::new();
        for (&i, &size) in &self.sizes.items {
            if let Some(to) = at(i) {
                next_items.insert(to, size);
            }
        }
        self.sizes.items = next_items;
        self.count = diff.new_len;
        self.follow_items(at);
        self.kept.sort_unstable();
        self.rebuild_offsets();
        self.after_items_changed(anchor, natural_before);
    }

    /// The runtime never got the binds of `slots` (their items changed
    /// first): each cell shows what it showed before them, and the window
    /// asks again.
    pub(super) fn unrequest(&mut self, slots: &[u32]) {
        for &slot in slots {
            if let Some(s) = self.slots.get_mut(slot as usize) {
                s.requested = s.rendered;
            }
        }
    }

    /// The items moved as `shift` says (an item's new index, `None` when it
    /// is gone): the cells, the items kept rendered and the rows the
    /// runtime is told follow them.
    fn follow_items(&mut self, shift: impl Fn(u32) -> Option<u32>) {
        self.kept = self.kept.iter().filter_map(|&i| shift(i)).collect();
        self.by_index.clear();
        // New indices not sent yet (items that moved before): the runtime
        // is told where they are now, or nothing for a cell that shows no
        // item of its own any more.
        let unsent = std::mem::take(&mut self.moved);
        // Cells whose item went, with the index their content still reads
        // and whether it showed that item.
        let mut orphans = Vec::new();
        for (slot, s) in self.slots.iter_mut().enumerate() {
            s.placed = s.placed.and_then(&shift);
            let index = s.index.and_then(&shift);
            let Some(new) = index else {
                if s.index.take().is_some() {
                    self.free.push(slot as u32);
                } else if let (Some(r), Some(n)) = (s.requested, s.requested.and_then(&shift))
                    && s.rendered == Some(r)
                {
                    // A free cell still showing an item that stays follows
                    // it (the runtime is told), so the item gets it back.
                    s.requested = Some(n);
                    s.rendered = Some(n);
                    if n != r {
                        self.moved.push((slot as u32, n));
                    }
                    continue;
                }
                // Its item went: its content follows the new data at its
                // old index, and shows the item now there (below). Else it
                // is bound again before it shows.
                if let Some(r) = s.requested.take()
                    && shift(r).is_none()
                {
                    orphans.push((slot, r, s.rendered == Some(r)));
                }
                s.rendered = None;
                continue;
            };
            s.index = Some(new);
            s.rendered = s.rendered.and_then(&shift);
            // The runtime's index for the cell follows its item at once, or
            // its content shows the item now at the old index.
            match s.requested.map(|r| (r, shift(r))) {
                Some((r, Some(n))) => {
                    s.requested = Some(n);
                    if n != r {
                        self.moved.push((slot as u32, n));
                    }
                }
                Some((r, None)) => {
                    orphans.push((slot, r, false));
                    s.requested = None;
                    s.rendered = None;
                }
                None => {}
            }
            self.by_index.insert(new, slot as u32);
        }
        if !orphans.is_empty() {
            self.adopt_orphans(orphans);
        }
        for (slot, previous) in unsent {
            if let Some(n) = shift(previous)
                && self.slots[slot as usize].requested == Some(n)
                && !self.moved.iter().any(|&(s, _)| s == slot)
            {
                self.moved.push((slot, n));
            }
        }
        self.free.sort_unstable();
        self.free.dedup();
    }

    /// Cells whose item went (`(slot, index, shown)`: the index their
    /// content reads, and whether it showed the item there) show the item
    /// now at that index. One no other cell shows is that item's (it takes
    /// the cell back as it is, as a spare cell's); one another cell shows
    /// too (an item moved there with its cell) shows nothing: the lists
    /// let its content go before it reads there (`move_rows` in
    /// `core/components.rs`, which does the same past the end, and the
    /// runtimes' lists), and it is the first a new item takes
    /// ([`Slot::stale`]).
    fn adopt_orphans(&mut self, orphans: Vec<(usize, u32, bool)>) {
        let mut shown: Vec<u32> = self.slots.iter().filter_map(|s| s.requested).collect();
        shown.sort_unstable();
        for (slot, r, was_shown) in orphans {
            let s = &mut self.slots[slot];
            if r < self.count && shown.binary_search(&r).is_err() {
                s.requested = Some(r);
                s.rendered = was_shown.then_some(r);
                s.stale = false;
            } else {
                s.stale = true;
            }
        }
    }

    /// After the items changed: the first visible item (`anchor`: its new
    /// index and where it showed) keeps its place, from a natural offset of
    /// `natural_before`.
    fn after_items_changed(&mut self, anchor: Option<(u32, f32)>, natural_before: f32) {
        if self.load_more_at.is_some() {
            self.load_more_at = None;
        }
        self.kept_item = anchor
            .filter(|_| !self.inverted)
            .map(|(moved_to, _)| moved_to);
        if let Some((moved_to, from_top)) = anchor {
            if self.inverted {
                // `anchor_end` restores the natural offset the list had;
                // the visible rows need it moved by as much as they did.
                let delta = (self.item_at(moved_to) - from_top).max(-self.inset.1) - natural_before;
                self.offset -= delta;
                self.splice_anchor -= delta;
            } else {
                self.keep_in_place(moved_to, from_top);
            }
        }
    }

    /// The first visible item and where it is in the viewport, for a
    /// change that should keep it in place: only while the list is
    /// scrolled past its start, as a browser's scroll anchoring. At the
    /// start, rows that arrive above the first show and push it down (a
    /// filter widened, a feed's new post), unless the list loads pages at
    /// its start: the page it prepends must not show, or the next would be
    /// asked for at once. An inverted list at its start (item 0 in view at
    /// the bottom) keeps its distance from the end instead, so what
    /// arrives there shows. In its parent's viewport, only while the
    /// list's start is scrolled past (when it shows, the content below it
    /// moves instead).
    fn visible_anchor(&self) -> Option<(u32, f32)> {
        (self.count > 0
            && self.viewport > 0.0
            && self.keeps_visible_rows()
            && (self.offset > 0.0 || (!self.parent && self.loads_at_start)))
            .then(|| {
                let top = self.natural_offset();
                let body = self.blocks().body;
                let row = self.find_row((top - body).max(0.0) as f64);
                let index = (row * self.columns).min(self.count - 1);
                (index, self.item_at(index) - top)
            })
    }

    /// The visible item a change of the items keeps in place, and where it
    /// is in the viewport, as [`Self::visible_anchor`]: the first row that
    /// starts in the viewport rather than one its start cuts through, which
    /// shows only its end. A change right after that row keeps the rows
    /// below in place and moves it up, as a change above the viewport;
    /// otherwise the rows being read would all move down. A row taller
    /// than the viewport, with no row starting in view, is the anchor
    /// itself.
    fn reading_anchor(&self) -> Option<(u32, f32)> {
        let (index, from_top) = self.visible_anchor()?;
        // A row a pixel's rounding past the start shows whole.
        if from_top >= -PIN_SLACK {
            return Some((index, from_top));
        }
        let next = (self.row_of(index) + 1) * self.columns;
        Some(
            Some(next)
                .filter(|&next| next < self.count)
                .map(|next| (next, self.item_at(next) - self.natural_offset()))
                .filter(|&(_, next_from_top)| next_from_top < self.viewport)
                .unwrap_or((index, from_top)),
        )
    }

    /// Whether `row`, which the viewport's start (at `natural`) cuts
    /// through, lies above the row [`Self::reading_anchor`] keeps in place:
    /// more than a pixel's rounding of it is past the start and the next
    /// row starts in view. A row taller than the viewport is the anchor
    /// itself.
    fn cut_above_a_row_in_view(&self, row: u32, natural: f32) -> bool {
        let next = (row + 1) * self.columns;
        self.viewport > 0.0
            && next < self.count
            && self.item_at(row * self.columns) - natural < -PIN_SLACK
            && self.item_at(next) - natural < self.viewport
    }

    /// Whether `row`, never measured, lies above the item the last change of
    /// the items kept in place ([`Self::kept_item`]): rows inserted above
    /// the rows being read can land in the viewport (the list was scrolled
    /// to its start, its header in view), and measured they must not push
    /// those rows down, wherever in the viewport they start. Rows inserted
    /// below the first row in view are not above that item, and push the
    /// rows below them as usual.
    fn above_kept_item(&self, row: u32) -> bool {
        self.kept_item
            .filter(|&kept| kept < self.count)
            .is_some_and(|kept| row < self.row_of(kept))
    }

    /// The row the viewport starts in, by its first item, and how far
    /// past the row's start the viewport starts, in natural coordinates
    /// (`ref.measureScrollPosition()`); `None` without items or a
    /// viewport. Before the first row (a header, padding) it is item 0, a
    /// negative distance away.
    pub(super) fn scroll_position(&self) -> Option<(u32, f32)> {
        if self.count == 0 || self.viewport <= 0.0 {
            return None;
        }
        let top = self.natural_offset();
        let body = self.blocks().body;
        let row = self
            .find_row((top - body).max(0.0) as f64)
            .min(self.row_count() - 1);
        let index = (row * self.columns).min(self.count - 1);
        Some((index, top - self.item_at(index)))
    }

    /// Scrolls so item `index` starts `from_top` below the viewport's start
    /// again (a list that is not inverted).
    fn keep_in_place(&mut self, index: u32, from_top: f32) {
        let delta = self.item_at(index) - from_top - self.natural_offset();
        self.compensate_layout_offset(delta);
        self.splice_anchor += delta;
    }

    /// Whether changes before the viewport keep the visible rows in place:
    /// unless the view around the list already does so. Inverted lists keep their
    /// distance from the end (the bottom), unless they load at their start
    /// (`onLoadMoreAtStart`, which opts in) and are laid out and scrolled
    /// away from it: at the start they keep showing item 0 (a chat's newest
    /// message).
    fn keeps_visible_rows(&self) -> bool {
        self.keeps_visible_rows_at(self.natural_offset())
    }

    /// [`ListState::keeps_visible_rows`] with the viewport at `natural`.
    fn keeps_visible_rows_at(&self, natural: f32) -> bool {
        if self.outer_anchors {
            return false;
        }
        // At rest, an inverted list's viewport starts the trailing inset
        // before item 0 (under a composer floating over it).
        !self.inverted
            || (self.loads_at_start
                && !self.anchored_end.is_nan()
                && natural + self.inset.1 > PIN_SLACK)
    }

    /// Where the viewport starts in natural coordinates while a layout
    /// measures its cells, counting what the measurements so far moved the
    /// visible rows by: the layout scrolls by that only once it measured
    /// every cell, and a row above the viewport that earlier rows pushed
    /// down is still above it. An inverted list's `content_len` already
    /// holds what this layout changed (a page spliced at its end, rows
    /// measured above the viewport) before `anchor_end` moves the offset to
    /// match, so it counts from the end it last anchored to. Content that
    /// shrank under the offset ends the viewport at its new end, where the
    /// scroll view clamps it (#3925).
    fn measuring_natural_offset(&self) -> f32 {
        if self.inverted && !self.anchored_end.is_nan() {
            // The end it anchored to rests the content's end the trailing
            // inset above the viewport's end.
            self.anchored_end - self.inset.1 - self.offset - self.measured_scroll
        } else if self.inverted {
            self.natural_offset()
        } else if self.parent {
            self.natural_offset() + self.measured_scroll
        } else {
            // Past the end the content now has (it shrank under the
            // offset), the scroll view clamps: the viewport starts there.
            (self.offset + self.measured_scroll).min(self.own_end()) - self.leading()
        }
    }

    /// The scroll a splice asked for, once.
    pub(super) fn take_splice_anchor(&mut self) -> f32 {
        std::mem::take(&mut self.splice_anchor)
    }

    /// A platform clamps the offset as the viewport grows or the content
    /// shrinks, and reports where it went only later (Android at its next
    /// layout, and step by step while the resize animates). A list that
    /// follows its end is no further than the end it last anchored to:
    /// scrolling on from the offset before the clamp would count it twice.
    /// A list without a height does not anchor its end.
    pub(super) fn clamp_to_anchored_end(&mut self) {
        // The lists that follow an end are the ones that watch who scrolls.
        if !self.watches_scroll_ownership() || self.viewport <= 0.0 || self.user_owns_scroll() {
            return;
        }
        // A splice moved the offset already, not yet the platform.
        let past = self.offset - self.splice_anchor - self.anchored_end;
        if past > 0.0 {
            self.offset -= past;
        }
    }

    /// Records a `ScrollBy` sent to the platform.
    pub(super) fn issue_scroll_by(&mut self, delta: f32) {
        self.issued += 1;
        self.pending.push((self.issued, PendingScroll::By(delta)));
    }

    pub(super) fn retract_scroll_by(&mut self) -> Option<f32> {
        let (issued, PendingScroll::By(delta)) = self.pending.last().copied()? else {
            return None;
        };
        debug_assert_eq!(self.issued, issued);
        self.pending.pop();
        self.issued -= 1;
        Some(delta)
    }

    /// Records a `ScrollTo` sent to the platform.
    pub(super) fn issue_scroll_to(&mut self, offset: f32, animated: bool) {
        self.issued += 1;
        push_pending(
            &mut self.pending,
            self.issued,
            PendingScroll::To { offset, animated },
        );
    }

    /// The platform reports its offset after applying `applied` of the
    /// issued scrolls: scrolls it has not applied yet still count, so a
    /// report that predates them does not move the window backwards.
    /// Returns `(moved_or_displaced, delta)`, where `delta` is the
    /// displacement relative to the committed position (excluding core-issued
    /// `ScrollBy` anchors and instant `ScrollTo` jumps).
    pub(super) fn reported_clamped(
        &mut self,
        offset: f32,
        applied: u32,
        limits: Option<(f32, f32)>,
    ) -> (bool, f32) {
        let had_instant_to = self.pending.iter().any(|&(_, s)| {
            matches!(
                s,
                PendingScroll::To {
                    animated: false,
                    ..
                }
            )
        });
        self.pending.retain(|&(n, _)| n > applied);
        let limits = limits.or_else(|| (self.viewport > 0.0).then(|| self.offset_limits()));
        // Any uncommitted splice anchor shifts the pending coordinate frame
        // after every already-issued scroll until `commit` emits its ScrollBy.
        let at = replay_shown(offset, &self.pending) + self.splice_anchor;
        let at = if let Some((min, max)) = limits
            && self
                .pending
                .iter()
                .any(|(_, s)| !matches!(s, PendingScroll::To { animated: true, .. }))
        {
            at.clamp(min, max)
        } else {
            at
        };
        let prior = self.offset;
        let settled = self.settled();
        // Keep the end-follow position across fractional reports, but do
        // not quantize reading pins, in-flight scrolls, or native overscroll.
        let at = if settled
            && (self.bottom() || self.follow_end.is_some())
            && !matches!(self.pin, Some(Pin::Reading { .. }))
            && prior == self.anchored_end
            && (prior - at).abs() <= PIN_SLACK
            && limits
                .is_some_and(|(min, max)| (min..=max).contains(&at) && (min..=max).contains(&prior))
        {
            prior
        } else {
            at
        };
        // Explicit own-list ScrollTo targets pass through unclamped for native
        // insets, so platform clamping on the ACK is not user scroll displacement.
        let baseline = match limits.filter(|_| had_instant_to) {
            Some((min, max)) => {
                let clamped = prior.clamp(min, max);
                at.clamp(prior.min(clamped), prior.max(clamped))
            }
            None => prior,
        };
        let delta = at - baseline;
        (self.moved_to(at, settled), delta)
    }

    #[cfg(test)]
    pub(super) fn reported(&mut self, offset: f32, applied: u32) -> bool {
        self.reported_clamped(offset, applied, None).0
    }

    /// Where the platform's last report shows the content after applying
    /// instant scrolls. Animated scrolls contribute only reported movement.
    pub(super) fn shown_offset(&self, reported: f32) -> f32 {
        replay_shown(reported, &self.pending)
    }

    /// No scroll the core issued (or uncommitted splice anchor) is waiting for
    /// the platform.
    pub(super) fn settled(&self) -> bool {
        self.pending.is_empty() && self.splice_anchor == 0.0
    }

    /// The list is at `at`; `settled`: with every scroll the core issued
    /// applied, so a pinned target the list is away from was left by the
    /// user. Returns whether the scroll position changed or displaced a
    /// reading pin.
    fn moved_to(&mut self, at: f32, settled: bool) -> bool {
        let moved = at != self.offset;
        if moved {
            // Still moving: a settling glide holds its place to rest.
            if let ScrollOwnership::Settling(since) = &mut self.ownership {
                *since = crate::time::now();
            }
            let step = at - self.offset;
            let step = if self.inverted { -step } else { step };
            self.lead = next_lead(self.lead, step, self.viewport);
            if (at - self.offset).abs() > PIN_SLACK {
                // Not a platform's rounding: the user scrolled.
                self.moved_by_scroll = true;
                self.kept_item = None;
            }
            self.offset = at;
            self.dirty = true;
        }
        let reading_displaced =
            matches!(&self.pin, Some(Pin::Reading { at: expected, .. }) if at != *expected);
        if reading_displaced {
            // Replay already includes every unapplied correction. A real
            // displacement wins immediately, even with corrections pending.
            self.pin = None;
        }
        if let Some(Pin::Following {
            target,
            at: pinned,
            animating,
            automatic,
            nearest,
        }) = &mut self.pin
            && settled
        {
            if (at - *pinned).abs() <= PIN_SLACK {
                if *animating {
                    // Landed: a correction may follow.
                    *animating = false;
                    self.dirty = true;
                }
            } else if !*animating {
                // An automatic target remains the latest intent while the
                // user operates the list; explicit pins end on user scroll.
                self.pin = automatic.then_some(Pin::WaitingForIdle {
                    target: *target,
                    animated: false,
                });
            } else {
                let distance = (at - *pinned).abs();
                if distance > *nearest + PIN_SLACK {
                    // Away from where the animation goes: the user took
                    // over.
                    self.pin = None;
                } else {
                    *nearest = nearest.min(distance);
                }
            }
        }
        moved || reading_displaced
    }

    /// A layout correction changes the offset's coordinate basis, keeping
    /// its previous distance from the end. Inverted lists instead integrate
    /// end changes in `anchor_end`, separately from their visible-row correction.
    pub(super) fn compensate_layout_offset(&mut self, by: f32) {
        self.offset += by;
        if !self.inverted {
            self.anchored_end += by;
        }
    }

    /// A parent-viewport list already arranged this owner correction.
    pub(super) fn anchor_by(&mut self, by: f32) {
        self.compensate_layout_offset(by);
        if let Some(Pin::Following { at, .. } | Pin::Reading { at, .. }) = &mut self.pin {
            *at += by;
        }
        self.dirty = true;
    }

    /// Keeps following `target` after a scroll command sent the list to
    /// `offset` (animated or not); `None` (a plain offset) ends the pin.
    pub(super) fn pin(
        &mut self,
        target: Option<PinTarget>,
        offset: f32,
        animated: bool,
        automatic: bool,
    ) {
        // The app scrolled the list (`initialScrollIndex` too): where it
        // lands may be near the start, and other rows are read there.
        self.moved_by_scroll = true;
        self.kept_item = None;
        self.pin = target.map(|target| Pin::Following {
            target,
            at: offset,
            animating: animated,
            automatic,
            nearest: f32::INFINITY,
        });
    }

    /// Whether the list's End key follows its end (`Core::key_scrolled`):
    /// not in its parent's viewport (the key moves the view around it),
    /// nor inverted (End shows its first items).
    pub(super) fn follows_end_key(&self) -> bool {
        !self.parent && !self.inverted
    }

    /// Whether the list follows its end (`scrollToEnd` or End).
    pub(super) fn follows_end(&self) -> bool {
        matches!(
            self.pin,
            Some(Pin::Following {
                target: PinTarget::End,
                ..
            })
        )
    }

    /// The user scrolled away from the target the list followed.
    pub(super) fn unpin(&mut self) {
        self.pin = None;
    }

    /// Whether a non-animated explicit scroll pin is active and eligible to
    /// release once the viewport and its nested parent-viewport lists settle.
    pub(super) fn can_settle_pin(&self) -> bool {
        matches!(
            self.pin,
            Some(Pin::Following {
                animating: false,
                automatic: false,
                ..
            })
        )
    }

    /// Who owns the scroll (`ScrollOwnership`).
    #[cfg(test)]
    pub(super) fn ownership(&self) -> ScrollOwnership {
        self.ownership
    }

    /// Whether the list listens to the scroll lifecycle for itself
    /// (`SCROLL_OWNERSHIP_EVENTS`): it follows its end in a scroll view
    /// of its own. A `viewport="parent"` list sets `follow_end` and
    /// `alignment` aside ([`ListState::set_parent`]), so it never
    /// `anchor_end`s — the view around it owns the drag; an inverted
    /// list has no end to chase.
    pub(super) fn watches_scroll_ownership(&self) -> bool {
        !self.parent
            && !self.inverted
            && (self.follow_end.is_some() || self.alignment == ListAlignment::Bottom)
    }

    /// A scroll lifecycle event mounted for the list itself
    /// (`SCROLL_OWNERSHIP_EVENTS`): a drag start gives the scroll to the
    /// user and rest gives it back; a `ScrollEnd` arriving under a new
    /// drag (a late `didEndDecelerating`, a programmatic scroll ending
    /// with a finger down) is not the new drag's end.
    pub(super) fn scroll_lifecycle(&mut self, kind: EventKind) {
        match kind {
            EventKind::ScrollDragStart => {
                self.ownership = ScrollOwnership::Dragging;
                self.unpin();
            }
            EventKind::ScrollDragEnd => {
                // To `Settling`, never `Idle`: momentum or a bounce back
                // may still come, and the follow must not reopen between.
                if matches!(self.ownership, ScrollOwnership::Dragging) {
                    self.ownership = ScrollOwnership::Settling(crate::time::now());
                }
            }
            EventKind::MomentumStart => {
                if !matches!(self.ownership, ScrollOwnership::Dragging) {
                    self.ownership = ScrollOwnership::Settling(crate::time::now());
                }
                self.unpin();
            }
            EventKind::ScrollEnd if !matches!(self.ownership, ScrollOwnership::Dragging) => {
                self.ownership = ScrollOwnership::Idle;
            }
            _ => {}
        }
    }

    /// A scroll command takes the scroll back: `scrollToEnd` even from a
    /// finger still down (the app's jump to the bottom), `scrollTo` and
    /// `scrollToIndex` only from a settling release — a drag in progress
    /// keeps its place.
    pub(super) fn command_scrolled(&mut self, to_end: bool) {
        if to_end || matches!(self.ownership, ScrollOwnership::Settling(_)) {
            self.ownership = ScrollOwnership::Idle;
        }
    }

    /// Whether the user's gesture owns the scroll, keeping `anchor_end`
    /// from following the end. `Settling` quiet for [`SETTLE_QUIET`]
    /// heals to `Idle`: a release that never glides (or a `ScrollEnd` a
    /// platform never sent) still recovers.
    pub(super) fn user_owns_scroll(&mut self) -> bool {
        match self.ownership {
            ScrollOwnership::Idle => false,
            ScrollOwnership::Dragging => true,
            ScrollOwnership::Settling(since) => {
                if crate::time::now().saturating_duration_since(since) >= SETTLE_QUIET {
                    self.ownership = ScrollOwnership::Idle;
                    false
                } else {
                    true
                }
            }
        }
    }

    /// The content offset for `target` with the sizes known now.
    pub(super) fn target_offset(&self, target: PinTarget) -> f32 {
        match target {
            PinTarget::End => self.end_offset(),
            PinTarget::Index {
                index,
                view_position,
                view_offset,
            } => self.offset_for_index(index, view_position, view_offset),
        }
    }

    /// A new automatic request replaces the previous target without issuing a
    /// native scroll while interaction is unknown or active.
    pub(super) fn wait_for_idle(&mut self, target: PinTarget, animated: bool) {
        self.pin = Some(Pin::WaitingForIdle { target, animated });
        self.dirty = true;
    }

    pub(super) fn idle(&self) -> bool {
        self.interaction == Some(0)
    }

    /// The platform reports the list's own hover and focus-within together.
    /// Child focus style propagation cannot temporarily make this list idle.
    pub(super) fn interaction(&mut self, states: u16) {
        if !self.automatic {
            return;
        }
        let states =
            states & (crate::tailwind::state::HOVERED | crate::tailwind::state::FOCUS_WITHIN);
        if self.interaction != Some(states) {
            self.interaction = Some(states);
            self.dirty = true;
        }
    }

    /// After measurements: where a pinned list goes for its target, which
    /// moved as estimated sizes became real ones. The pin ends once the
    /// list is there and every item in the viewport is measured (nothing
    /// visible can move it any more).
    #[cfg(test)]
    pub(super) fn follow_pin(&mut self, anchored: f32) -> Follow {
        let (follow, check_settle) = self.follow_pin_step(anchored);
        if check_settle && self.viewport_measured() {
            self.pin = None;
        }
        follow
    }

    /// Advances a pinned list to its current target without dropping a
    /// non-animated explicit pin yet. Returns `(follow, check_settle)`, where
    /// `check_settle` is true when the caller may end the pin once the
    /// viewport (including bound cells and nested parent-viewport lists) is
    /// settled.
    pub(super) fn follow_pin_step(&mut self, anchored: f32) -> (Follow, bool) {
        let Some(pin) = self.pin.clone() else {
            return (Follow::Stay, false);
        };
        if self.viewport <= 0.0 {
            return (Follow::Stay, false);
        }
        let (target, mut at, animating, automatic, mut nearest) = match pin {
            Pin::Reading { .. } => return (Follow::Stay, false),
            Pin::WaitingForIdle { target, animated } => {
                if self.interaction != Some(0) {
                    return (Follow::Stay, false);
                }
                let offset = self.target_offset(target);
                self.pin(Some(target), offset, animated, true);
                if !animated {
                    self.jump(offset);
                }
                return (Follow::To { offset, animated }, false);
            }
            Pin::Following {
                target,
                at,
                animating,
                automatic,
                nearest,
            } => {
                if automatic && !self.idle() {
                    self.wait_for_idle(target, animating);
                    return (Follow::Stay, false);
                }
                (target, at, animating, automatic, nearest)
            }
        };
        let offset = self.target_offset(target);
        if animating {
            // The platform moves an animation in flight along with the
            // anchoring scroll; the web moves only where it goes, so the
            // list may report itself farther from there by as much.
            at += anchored;
            nearest += anchored.abs();
            let follow = if (offset - at).abs() > PIN_SLACK {
                at = offset;
                // The retargeted animation comes nearer from where it is.
                nearest = f32::INFINITY;
                Follow::To {
                    offset,
                    animated: true,
                }
            } else {
                Follow::Stay
            };
            self.pin = Some(Pin::Following {
                target,
                at,
                animating,
                automatic,
                nearest,
            });
            return (follow, false);
        }
        let delta = offset - self.offset;
        if delta != 0.0 {
            self.jump(offset);
        }
        self.pin = Some(Pin::Following {
            target,
            at: offset,
            animating,
            automatic,
            nearest,
        });
        let follow = if delta == 0.0 {
            Follow::Stay
        } else {
            Follow::By(delta)
        };
        (follow, !automatic)
    }

    /// Whether a scroll command's target is still followed.
    pub(super) fn pinned(&self) -> bool {
        self.pin.is_some()
    }

    pub(super) fn source_row_matches_layout(&self, index: u32, size: f32) -> bool {
        // An exact estimate already places the clean cell at its actual extent.
        index < self.count && self.effective(index) == size
    }

    pub(super) fn reading_point(&self) -> Option<&SourcePoint> {
        match &self.pin {
            Some(Pin::Reading { point, .. }) => Some(point),
            _ => None,
        }
    }

    /// Keep the source glyph the reader saw at the same viewport position.
    /// Explicit navigation wins; end-follow prevents starting a new reading pin.
    pub(super) fn anchor_source(
        &mut self,
        explicit: bool,
        anchored: f32,
        position: Option<SourcePosition>,
    ) -> f32 {
        if explicit || self.parent || self.horizontal || self.inverted {
            if matches!(self.pin, Some(Pin::Reading { .. })) {
                self.pin = None;
            }
            return 0.0;
        }
        if let Some(Pin::Reading { point, line, at }) = self.pin.clone() {
            let position = position.unwrap_or(SourcePosition::Closed);
            if position == SourcePosition::Pending {
                // `self.offset` already reflects item/splice anchoring and any
                // native clamp prediction for this commit.
                self.pin = Some(Pin::Reading {
                    point,
                    line,
                    at: self.offset,
                });
                return 0.0;
            }
            if let SourcePosition::Ready(y) = position {
                let offset = self.clamped(y - line);
                // `at` includes earlier issued corrections, but not this
                // turn's item/splice anchoring. A native report may have
                // overwritten its speculative offset; count that anchoring
                // exactly once in the final relative command.
                let delta = offset - at - anchored;
                self.offset = offset;
                self.pin = Some(Pin::Reading {
                    point,
                    line,
                    at: offset,
                });
                return delta;
            }
            self.pin = None;
        }
        0.0
    }

    /// Viewport range for establishing a new reading pin when eligible.
    /// `content_len` is the committed length when called from `set_scroll_offset`
    /// and the current length when called from `update_list`.
    pub(super) fn wants_reading_pin(&self, explicit: bool, content_len: f32) -> Option<(f32, f32)> {
        if explicit || self.parent || self.horizontal || self.inverted || self.pin.is_some() {
            return None;
        }
        let near_end = self
            .follow_end
            .is_some_and(|threshold| content_len - self.viewport - self.offset <= threshold);
        if near_end
            || !self
                .pending
                .iter()
                .all(|(_, scroll)| matches!(scroll, PendingScroll::By(_)))
        {
            return None;
        }
        Some((self.offset, self.offset + self.viewport))
    }

    pub(super) fn set_reading_pin(&mut self, point: SourcePoint, y: f32) {
        self.pin = Some(Pin::Reading {
            point,
            line: y - self.offset,
            at: self.offset,
        });
    }

    /// Inclusive item range overlapping the current viewport.
    pub(super) fn viewport_items(&self) -> Option<(u32, u32)> {
        let start = self.natural_offset();
        self.items_in(start, start + self.viewport)
    }

    /// Whether every item overlapping the viewport has its measured size.
    pub(super) fn viewport_measured(&self) -> bool {
        let start = self.natural_offset();
        self.items_in(start, start + self.viewport)
            .is_none_or(|(first, last)| {
                self.sizes.items.range(first..=last).count() == (last - first + 1) as usize
            })
    }

    /// Whether item `i` currently has a measured main-axis size.
    pub(super) fn item_measured(&self, i: u32) -> bool {
        self.sizes.items.contains_key(&i)
    }

    /// The ready cell key bound to item `i`, if any.
    pub(super) fn ready_cell(&self, i: u32) -> Option<u32> {
        let slot = *self.by_index.get(&i)?;
        let slot = self.slots.get(slot as usize)?;
        (slot.ready() == Some(i)).then_some(slot.cell)
    }

    // --- Geometry ----------------------------------------------------------

    fn effective(&self, i: u32) -> f32 {
        self.sizes.items.get(&i).copied().unwrap_or(self.estimated)
    }

    fn row_count(&self) -> u32 {
        self.count.div_ceil(self.columns)
    }

    fn row_of(&self, i: u32) -> u32 {
        i / self.columns
    }

    /// Size of row `r`: its largest item.
    fn row_size(&self, r: u32) -> f32 {
        let start = r.saturating_mul(self.columns);
        if start >= self.count {
            return 0.0;
        }
        if self.sizes.items.is_empty() {
            return self.estimated;
        }
        if self.columns == 1 {
            return self.effective(start).max(0.0);
        }
        let end = start.saturating_add(self.columns).min(self.count);
        let mut max = 0.0f32;
        let mut measured = 0u32;
        for (_, &s) in self.sizes.items.range(start..end) {
            max = max.max(s);
            measured += 1;
        }
        if measured < end - start {
            max = max.max(self.estimated);
        }
        max
    }

    /// Default stride of an unmeasured row (`estimated + main_gap`).
    fn row_stride_base(&self) -> f64 {
        self.estimated as f64 + self.main_gap() as f64
    }

    /// Offset of row `row` (sum of row strides `[0, row)`).
    fn row_prefix(&self, row: u32) -> f64 {
        let row = row.min(self.row_count());
        row as f64 * self.row_stride_base() + self.sizes.row_deltas.prefix_delta(row)
    }

    /// Sum of all row strides (including the trailing gap after the last row).
    fn rows_total(&self) -> f64 {
        self.row_count() as f64 * self.row_stride_base() + self.sizes.row_deltas.total_delta()
    }

    /// Largest row `r` with `row_prefix(r) <= y`, clamped to `0..row_count`.
    fn find_row(&self, y: f64) -> u32 {
        self.sizes
            .row_deltas
            .find(y, self.row_count(), self.row_stride_base())
    }

    /// Updates a single row's sparse delta from its current [`Self::row_size`].
    fn update_row_delta(&mut self, row: u32) {
        let delta = self.row_size(row) as f64 - self.estimated as f64;
        self.sizes.row_deltas.set(row, delta);
    }

    /// The gap between rows along the main axis.
    fn main_gap(&self) -> f32 {
        if self.horizontal {
            self.content.column_gap.0
        } else {
            self.content.row_gap.0
        }
    }

    /// The gap between columns.
    pub(super) fn cross_gap(&self) -> f32 {
        if self.horizontal {
            self.content.row_gap.0
        } else {
            self.content.column_gap.0
        }
    }

    fn main_padding(&self) -> (f32, f32) {
        self.main_edges(&self.content.padding)
    }

    fn main_edges(&self, p: &crate::EdgeInsets) -> (f32, f32) {
        if self.horizontal && self.mirrored {
            (p.right.0, p.left.0)
        } else if self.horizontal {
            (p.left.0, p.right.0)
        } else {
            (p.top.0, p.bottom.0)
        }
    }

    pub(super) fn cross_padding(&self) -> (f32, f32) {
        let p = &self.content.padding;
        if self.horizontal {
            (p.top.0, p.bottom.0)
        } else {
            (p.left.0, p.right.0)
        }
    }

    fn rows_changed(&mut self) {
        self.parent_offsets_changed |= self.parent;
        self.dirty = true;
    }

    /// Moves the offsets from the estimate `from` to [`Self::estimated`].
    ///
    /// Rows not measured follow [`Self::row_stride_base`]. A measured row of
    /// a list of one column keeps its size, so its delta changes by as much
    /// as the estimate did. A row measured at `from` itself has no delta to
    /// change, and a partly measured row of several columns is as long as
    /// the estimate at least: those lists are rebuilt.
    fn estimate_changed(&mut self, from: f32) {
        let to = self.estimated;
        if self.columns == 1
            && from.max(to) <= SHIFTED_ESTIMATE_MAX
            && self.sizes.row_deltas.len() == self.sizes.items.len()
        {
            self.sizes.row_deltas.shift(from as f64 - to as f64);
            self.dirty = true;
        } else {
            self.rebuild_offsets();
        }
    }

    fn rebuild_offsets(&mut self) {
        self.parent_offsets_changed |= self.parent;
        if self.sizes.items.is_empty() || self.count == 0 {
            self.sizes.row_deltas.clear();
            self.dirty = true;
            return;
        }
        let est = self.estimated as f64;
        let cols = self.columns;
        let count = self.count;
        if cols == 1 {
            self.sizes.row_deltas.rebuild_from_sorted(
                self.sizes
                    .items
                    .iter()
                    .take_while(|&(&i, _)| i < count)
                    .map(|(&i, &s)| (i, s.max(0.0) as f64 - est)),
            );
        } else {
            let est_f32 = self.estimated;
            let mut row_entries = Vec::new();
            let mut cur_row: Option<(u32, f32, u32)> = None;
            let flush = |cur: (u32, f32, u32), out: &mut Vec<(u32, f64)>| {
                let (r, mut max, measured) = cur;
                let row_items = ((r + 1) * cols).min(count) - r * cols;
                if measured < row_items {
                    max = max.max(est_f32);
                }
                let delta = max as f64 - est;
                if delta != 0.0 {
                    out.push((r, delta));
                }
            };
            for (&i, &s) in self.sizes.items.iter().take_while(|&(&i, _)| i < count) {
                let r = i / cols;
                match cur_row {
                    Some((cr, max, cnt)) if cr == r => {
                        cur_row = Some((cr, max.max(s), cnt + 1));
                    }
                    Some(prev) => {
                        flush(prev, &mut row_entries);
                        cur_row = Some((r, s.max(0.0), 1));
                    }
                    None => {
                        cur_row = Some((r, s.max(0.0), 1));
                    }
                }
            }
            if let Some(prev) = cur_row {
                flush(prev, &mut row_entries);
            }
            self.sizes
                .row_deltas
                .rebuild_from_sorted(row_entries.into_iter());
        }
        self.dirty = true;
    }

    /// Length of the item rows (no trailing gap).
    fn items_len(&self) -> f32 {
        if self.count == 0 {
            0.0
        } else {
            self.rows_total() as f32 - self.main_gap()
        }
    }

    /// Start of each block of content, in natural coordinates.
    pub(super) fn blocks(&self) -> Blocks {
        let gap = self.main_gap();
        let (start, end) = self.main_padding();
        let [header, footer, empty] = &self.extras;
        let mut at = start;
        let mut any = false;
        let mut place = |present: bool, size: f32| {
            if !present {
                return at;
            }
            if any {
                at += gap;
            }
            any = true;
            let here = at;
            at += size;
            here
        };
        let header_at = place(header.present(), header.size);
        let body_at = if self.count > 0 {
            place(true, self.items_len())
        } else {
            place(empty.present(), empty.size)
        };
        let footer_at = place(footer.present(), footer.size);
        Blocks {
            header: header_at,
            body: body_at,
            footer: footer_at,
            total: at + end,
        }
    }

    /// Total content length along the main axis (what the platform
    /// scrolls).
    pub(super) fn content_len(&self) -> f32 {
        let total = self.blocks().total;
        if self.inverted {
            // What the content insets leave of the viewport: short content
            // lies between them, where the platforms rest a scroll view too
            // short to scroll.
            total.max((self.viewport - self.inset.0 - self.inset.1).max(0.0))
        } else if self.bottom() {
            total.max(self.viewport)
        } else {
            total
        }
    }

    /// Content coordinate of a span at natural position `at` of length
    /// `size`.
    pub(super) fn to_content(&self, at: f32, size: f32) -> f32 {
        if self.inverted {
            self.content_len() - at - size
        } else {
            at + self.leading()
        }
    }

    /// The viewport's start in natural coordinates.
    fn natural_offset(&self) -> f32 {
        if self.inverted {
            self.content_len() - self.offset - self.viewport
        } else {
            self.offset - self.leading()
        }
    }

    /// Rests at the end of its content (`alignment="bottom"`).
    fn bottom(&self) -> bool {
        self.alignment == ListAlignment::Bottom && !self.inverted
    }

    /// The free space before content shorter than a bottom-aligned list's
    /// viewport, which keeps its rows at the bottom.
    fn leading(&self) -> f32 {
        if self.bottom() {
            (self.viewport - self.blocks().total).max(0.0)
        } else {
            0.0
        }
    }

    /// Natural position of item `i` (its row's start).
    pub(super) fn item_at(&self, i: u32) -> f32 {
        self.blocks().body + self.row_prefix(self.row_of(i)) as f32
    }

    /// Size and position of each cell across the main axis: `(offset,
    /// size)` of column `col`. On a terminal's grid of `cell` points
    /// across, every column is as many whole Cells (the share rounded
    /// down, the Cells left over after the last column): rounded each on
    /// its own, they would run into the padding at the end.
    pub(super) fn column(&self, cross: f32, col: u32, cell: Option<f32>) -> (f32, f32) {
        let (start, end) = self.cross_padding();
        let gap = self.cross_gap();
        let n = self.columns as f32;
        let mut width = ((cross - start - end - gap * (n - 1.0)) / n).max(0.0);
        if let Some(cell) = cell.filter(|&c| c > 0.0) {
            width = (width / cell + 1e-3).floor() * cell;
        }
        (start + col as f32 * (width + gap), width)
    }

    /// The cross-axis span of extras: the content width inside padding.
    pub(super) fn full_width(&self, cross: f32) -> (f32, f32) {
        let (start, end) = self.cross_padding();
        (start, (cross - start - end).max(0.0))
    }

    /// A cell's cross-axis origin within its column, or an extra's full span.
    pub(super) fn align_cross(&self, start: f32, cross: f32, cell: f32) -> f32 {
        let free = cross - cell;
        let align = self
            .content
            .align_items
            .unwrap_or(taffy::AlignItems::STRETCH);
        start
            + if align == taffy::AlignItems::CENTER {
                free / 2.0
            } else if align == taffy::AlignItems::FLEX_END {
                free
            } else {
                0.0
            }
    }

    /// Main-axis size of item `i`'s row.
    pub(super) fn row_extent(&self, i: u32) -> f32 {
        self.row_size(self.row_of(i))
    }

    pub(super) fn column_of(&self, i: u32) -> u32 {
        i % self.columns
    }

    // --- Updates -----------------------------------------------------------

    pub(super) fn set_count(&mut self, count: u32) {
        if count == self.count {
            return;
        }
        let old = self.count;
        self.count = count;
        self.parent_offsets_changed |= self.parent;
        self.items_changed = true;
        // The rows past the end went: a cell that showed one shows whatever
        // comes there next only once bound again.
        for s in &mut self.slots {
            if s.requested.is_some_and(|r| r >= count) {
                s.requested = None;
                s.rendered = None;
                s.stale = true;
            }
            if s.placed.is_some_and(|p| p >= count) {
                s.placed = None;
            }
        }
        if count < old {
            // Rows past the new end went: the lookahead starts over.
            self.prefetched = None;
        }
        if count < old && !self.sizes.items.is_empty() {
            self.sizes.items.split_off(&count);
            self.sizes.row_deltas.truncate(self.row_count());
        }
        let kept_rows = old.div_ceil(self.columns).min(self.row_count());
        if self.columns > 1 && kept_rows > 0 && !self.sizes.items.is_empty() {
            self.update_row_delta(kept_rows - 1);
        }
        self.dirty = true;
        if self.load_more_at.is_some_and(|c| c != count) {
            self.load_more_at = None;
        }
    }

    pub(super) fn set_estimated(&mut self, estimated: f32) {
        if estimated > 0.0 && estimated != self.estimated {
            // Rows not measured above the viewport change length: what is
            // visible stays where it is.
            let anchor = self.visible_anchor().filter(|_| !self.inverted);
            let from = std::mem::replace(&mut self.estimated, estimated);
            self.estimate_changed(from);
            if let Some((index, from_top)) = anchor {
                self.keep_in_place(index, from_top);
            }
        }
    }

    /// Whether the cells change width: they are laid out again
    /// (`Core::layout_cells`), which only runs in a turn that lays out.
    pub(super) fn set_columns(&mut self, columns: u32) -> bool {
        let columns = columns.max(1);
        if columns != self.columns {
            // The first visible item stays where it is (a window resized to
            // fit more or fewer columns), not the offset: at the old offset
            // the rows show other items.
            let anchor = self.visible_anchor().filter(|_| !self.inverted).map(
                |(index, from_top)| match self.columns_anchor {
                    Some(kept) if kept < self.count && self.row_of(kept) == self.row_of(index) => {
                        (kept, from_top)
                    }
                    _ => (index, from_top),
                },
            );
            self.columns_anchor = anchor.map(|(index, _)| index);
            self.columns = columns;
            // Cells change width: their sizes are measured again.
            self.sizes.clear();
            // Items regroup into other rows: the lookahead starts over.
            self.prefetched = None;
            self.cells_cross = f32::NAN;
            self.rows_changed();
            if let Some((index, from_top)) = anchor {
                self.keep_in_place(index, from_top);
            }
            true
        } else {
            false
        }
    }

    /// `contentStyle`: it wins over `contentClass` when set. Whether the
    /// cells change width, as [`Self::set_columns`].
    pub(super) fn set_content(&mut self, content: ListContentStyle) -> bool {
        self.content_style = content;
        self.apply_content()
    }

    /// What `contentClass` sets. Whether the cells change width, as
    /// [`Self::set_columns`].
    pub(super) fn set_class_content(&mut self, content: ListContentStyle) -> bool {
        self.content_class = content;
        self.apply_content()
    }

    fn apply_content(&mut self) -> bool {
        let content = if self.content_style != ListContentStyle::default() {
            self.content_style
        } else {
            self.content_class
        };
        if content != self.content {
            let cross_changed = self.cross_padding() != {
                let p = &content.padding;
                if self.horizontal {
                    (p.top.0, p.bottom.0)
                } else {
                    (p.left.0, p.right.0)
                }
            } || self.cross_gap()
                != if self.horizontal {
                    content.row_gap.0
                } else {
                    content.column_gap.0
                }
                || self.content.align_items != content.align_items;
            self.content = content;
            if cross_changed {
                self.cells_cross = f32::NAN;
            }
            self.rows_changed();
            cross_changed
        } else {
            false
        }
    }

    pub(super) fn set_horizontal(&mut self, horizontal: bool) {
        if horizontal != self.horizontal {
            self.horizontal = horizontal;
            if horizontal && matches!(self.pin, Some(Pin::Reading { .. })) {
                self.pin = None;
            }
            self.sizes.clear();
            self.rows_changed();
        }
    }

    /// Whether it shows mirrored (horizontal, right to left): its left and
    /// right content padding keep their sides on screen.
    pub(super) fn set_mirrored(&mut self, mirrored: bool) {
        if mirrored != self.mirrored {
            self.mirrored = mirrored;
            let p = &self.content.padding;
            if self.horizontal && p.left != p.right {
                self.rows_changed();
            }
            let inset = &self.viewability.viewport_inset;
            if self.horizontal && inset.left != inset.right {
                self.dirty = true;
            }
        }
    }

    pub(super) fn set_inverted(&mut self, inverted: bool) {
        if self.parent {
            self.ignored |= if inverted { ignored::INVERTED } else { 0 };
            return;
        }
        if inverted != self.inverted {
            self.inverted = inverted;
            self.anchored_end = f32::NAN;
            if inverted && matches!(self.pin, Some(Pin::Reading { .. })) {
                self.pin = None;
            }
            self.dirty = true;
        }
        self.unwatch_scroll_ownership();
    }

    pub(super) fn set_follow_end(&mut self, threshold: Option<f32>, animated: bool) {
        self.follow_end_animated = animated;
        if self.parent {
            self.ignored |= if threshold.is_some() {
                ignored::FOLLOW_END
            } else {
                0
            };
            return;
        }
        if threshold != self.follow_end {
            self.follow_end = threshold;
            self.dirty = true;
        }
        self.unwatch_scroll_ownership();
    }

    pub(super) fn set_alignment(&mut self, alignment: ListAlignment) {
        if self.parent {
            self.ignored |= if alignment == ListAlignment::Top {
                0
            } else {
                ignored::ALIGNMENT
            };
            return;
        }
        if alignment != self.alignment {
            self.alignment = alignment;
            self.anchored_end = f32::NAN;
            self.dirty = true;
        }
        self.unwatch_scroll_ownership();
    }

    /// A list that stopped watching the scroll lifecycle
    /// (`watches_scroll_ownership` went false, and its `DragEnd` /
    /// `ScrollEnd` are no longer mounted) lets the held state go: a
    /// watch turning back on later must not find a stale `Dragging`.
    fn unwatch_scroll_ownership(&mut self) {
        if !self.watches_scroll_ownership() {
            self.ownership = ScrollOwnership::Idle;
        }
    }

    /// Keeps `items` rendered outside the window (none: only the window's).
    pub(super) fn set_kept(&mut self, mut items: Vec<u32>) {
        items.sort_unstable();
        items.dedup();
        if items != self.kept {
            self.kept = items;
            self.dirty = true;
        }
    }

    pub(super) fn set_sticky(&mut self, mut sticky: Vec<u32>) {
        sticky.sort_unstable();
        sticky.dedup();
        if sticky != self.sticky {
            self.sticky = sticky;
            self.dirty = true;
        }
    }

    /// `stickyHeaderOffset` as an animated value.
    pub(super) fn set_sticky_node(&mut self, node: Option<crate::animation::NodeId>) {
        if node != self.sticky_node {
            self.sticky_node = node;
            self.dirty = true;
        }
    }

    /// `stickyHeaderOffset`.
    pub(super) fn set_sticky_offset(&mut self, offset: f32) {
        let offset = if offset.is_finite() { offset } else { 0.0 };
        if offset != self.sticky_offset {
            self.sticky_offset = offset;
            self.dirty = true;
        }
    }

    /// A spare or pending paced cell can resize and return without a render.
    /// Measure it before anchoring, leaving newly adopted rows to
    /// [`Self::measured_unknown`].
    pub(super) fn item_to_measure(&self, slot: &Slot) -> Option<u32> {
        slot.ready().or_else(|| {
            let i = slot.rendered?;
            (slot.requested == Some(i) && self.sizes.items.contains_key(&i)).then_some(i)
        })
    }

    /// Records a measured size. Returns the change if the item's row lies
    /// above the visible rows (the caller scrolls by it so the visible
    /// content stays put): entirely before the viewport, or, measured for
    /// the first time, cut by the viewport's start with the next row
    /// starting in view, the row a change of the items keeps in place
    /// ([`Self::reading_anchor`]). A row is measured in the layout that
    /// first shows it, so one cut at its first measurement was never seen
    /// (rows inserted right after a cut row): its estimate only placed it.
    /// A row already measured is being read and keeps its start, the rows
    /// below it moving; in an inverted list that keeps the visible rows,
    /// one ending below the viewport's top keeps its top (its end) instead,
    /// the rows above it staying.
    pub(super) fn measured(&mut self, i: u32, size: f32) -> f32 {
        if i >= self.count {
            return 0.0;
        }
        let prev = self.sizes.items.get(&i).copied();
        if size.is_nan() {
            if prev.is_none() {
                return 0.0;
            }
        } else if prev == Some(size) {
            return 0.0;
        }
        let row = self.row_of(i);
        let before = self.row_size(row);
        let row_start = self.item_at(i);
        let forwarded = if self.descendant_anchors.is_empty() {
            0.0
        } else {
            self.by_index.get(&i).copied().map_or(0.0, |slot| {
                self.take_descendant_anchor(self.slots[slot as usize].cell)
            })
        };
        let natural = self.measuring_natural_offset() - forwarded;
        let unseen = prev.is_none();
        let above_viewport = (row_start < natural
            && (row_start + before <= natural
                || (unseen && self.cut_above_a_row_in_view(row, natural))))
            || (unseen && self.above_kept_item(row));
        // An inverted list lays its rows out from the bottom, but each row
        // still reads from its top, where a measured row that changes keeps
        // its place: one ending below the viewport's top moves the rows
        // under it (its newer rows), not those above.
        let read_from_its_top =
            self.inverted && !unseen && row_start + before <= natural + self.viewport;
        let keep = (above_viewport || read_from_its_top) && self.keeps_visible_rows_at(natural);
        if size.is_nan() {
            self.sizes.items.remove(&i);
        } else {
            self.sizes.items.insert(i, size);
        }
        let after = self.row_size(row);
        let delta = after - before;
        if delta != 0.0 {
            self.sizes
                .row_deltas
                .set(row, after as f64 - self.estimated as f64);
            self.rows_changed();
        } else {
            self.dirty = true;
        }
        let scroll = self.before_viewport_changed(keep, delta, natural);
        self.measured_scroll += scroll;
        scroll
    }

    /// The scroll that keeps the visible rows in place after something
    /// before the viewport changed by `delta` (at natural offset `natural`
    /// before the change), when `keep`. An inverted list cancels what
    /// `anchor_end` will scroll to keep its distance from the end, without
    /// going past its start.
    fn before_viewport_changed(&self, keep: bool, delta: f32, natural: f32) -> f32 {
        match (keep, self.inverted) {
            (false, _) => 0.0,
            (true, false) => delta,
            (true, true) => -delta.max(-(natural + self.inset.1)),
        }
    }

    /// Records the size of item `i` when it has none yet, without
    /// scrolling: for a cell the window just bound to the row it already
    /// shows (a cell that took back the row now at its index after the
    /// items changed, [`Self::adopt_orphans`]). No render lays it out
    /// again, so it is measured where it is placed, in the same commit, and
    /// the rows after it move with it. The window was set from the
    /// estimate: the list updates again in the next commit.
    pub(super) fn measured_unknown(&mut self, i: u32, size: f32) {
        if i >= self.count || size.is_nan() || self.sizes.items.contains_key(&i) {
            return;
        }
        let row = self.row_of(i);
        let before = self.row_size(row);
        self.sizes.items.insert(i, size);
        let after = self.row_size(row);
        if after != before {
            self.sizes
                .row_deltas
                .set(row, after as f64 - self.estimated as f64);
            self.rows_changed();
        } else {
            self.dirty = true;
        }
    }

    /// Records the size of an extra cell; returns the anchoring change as
    /// [`ListState::measured`] does.
    pub(super) fn measured_extra(&mut self, kind: ExtraKind, size: f32) -> f32 {
        let old = self.extras[kind as usize];
        if old.size == size {
            return 0.0;
        }
        let blocks = self.blocks();
        let natural = self.measuring_natural_offset() - self.take_descendant_anchor(old.cell);
        let keeps = self.keeps_visible_rows_at(natural);
        let extra = &mut self.extras[kind as usize];
        let delta = size - extra.size;
        extra.size = size;
        self.rows_changed();
        let at = match kind {
            ExtraKind::Header => blocks.header,
            ExtraKind::Footer => blocks.footer,
            ExtraKind::Empty => blocks.body,
        };
        // An extra entirely before the viewport's start (not one that was
        // empty at the top, with the list at the top); inverted lists at
        // their start keep their distance from the end (`anchor_end`).
        let old_end = at + size - delta;
        let keep = keeps && at < natural && old_end <= natural;
        let scroll = self.before_viewport_changed(keep, delta, natural);
        self.measured_scroll += scroll;
        scroll
    }

    /// Whether a placed cell's extent change is anchored by this list.
    pub(super) fn cell_anchors_scroll(&self, slot: CellSlot, cell: u32) -> Option<bool> {
        let (start, size) = match slot {
            CellSlot::Item(slot) => {
                let slot = self.slots.get(slot as usize).filter(|s| s.cell == cell)?;
                let index = slot.ready()?;
                (self.item_at(index), self.row_size(self.row_of(index)))
            }
            slot => {
                let blocks = self.blocks();
                let (kind, start) = match slot {
                    CellSlot::Header => (ExtraKind::Header, blocks.header),
                    CellSlot::Footer => (ExtraKind::Footer, blocks.footer),
                    CellSlot::Empty if self.count == 0 => (ExtraKind::Empty, blocks.body),
                    _ => return None,
                };
                let extra = self.extras[kind as usize];
                if extra.cell != cell {
                    return None;
                }
                (start, extra.size)
            }
        };
        let natural = self.natural_offset() - self.descendant_anchor(cell);
        // An explicit end pin already follows the resized content. Forwarding a
        // descendant's reading-anchor delta would move its destination again.
        Some(self.follows_end() || self.inverted || (start < natural && start + size <= natural))
    }

    fn descendant_anchor(&self, cell: u32) -> f32 {
        self.descendant_anchors
            .iter()
            .find_map(|&(key, delta)| (key == cell).then_some(delta))
            .unwrap_or(0.0)
    }

    fn take_descendant_anchor(&mut self, cell: u32) -> f32 {
        self.descendant_anchors
            .iter()
            .position(|&(key, _)| key == cell)
            .map_or(0.0, |at| self.descendant_anchors.swap_remove(at).1)
    }

    pub(super) fn note_descendant_anchor(&mut self, cell: u32, by: f32) {
        if let Some((_, delta)) = self
            .descendant_anchors
            .iter_mut()
            .find(|(key, _)| *key == cell)
        {
            *delta += by;
        } else {
            self.descendant_anchors.push((cell, by));
        }
    }

    pub(super) fn clear_descendant_anchors(&mut self) {
        self.descendant_anchors.clear();
    }

    /// Inverted lists keep their distance from the end of the content:
    /// returns how far to scroll after content or viewport changes (and
    /// starts at the end). Bottom-aligned lists start at the end too, and
    /// like other lists with `follow_end` stay at the end
    /// when the end moves away while they are within the threshold of it
    /// (a growing last item, a shrinking viewport); scrolled further up,
    /// they keep what is visible (content grows below it).
    ///
    /// `kept` is how far this commit's measurements moved the offset to keep
    /// the visible rows in place: that move says nothing about where the user
    /// is, so a list at its end is still at its end.
    ///
    /// With `follow_end_animated`, a step of [`ANIMATED_FOLLOW_STEP`] or more
    /// is left to an animated scroll to the end
    /// ([`ListState::take_animated_end`]), and while that scroll is in flight
    /// its pin follows the end, not this. A step the list's own resize made
    /// (its rows reflowed) is not content growing: it is followed at once.
    ///
    /// An end that came nearer as the viewport grew asks for no scroll: the
    /// platform clamps to it as the frame animates, and a scroll would land
    /// at once, ahead of that (the rows jump as the keyboard goes away).
    pub(super) fn anchor_end(&mut self, kept: f32) -> f32 {
        self.measured_scroll = 0.0;
        self.animated_end = false;
        let revealing = std::mem::take(&mut self.revealing);
        let resized = std::mem::take(&mut self.resized);
        let grew = std::mem::take(&mut self.grew);
        if self.viewport <= 0.0 {
            self.ownership = ScrollOwnership::Idle;
            return 0.0;
        }
        if !self.inverted {
            let end = self.own_end();
            if matches!(self.pin, Some(Pin::Reading { .. })) {
                // A temporary projection shrink is not an end-follow intent.
                self.anchored_end = end;
                return 0.0;
            }
            let bottom = self.bottom();
            let threshold = match self.follow_end {
                Some(threshold) => threshold,
                None if bottom => PIN_SLACK,
                None => {
                    self.anchored_end = end;
                    return 0.0;
                }
            };
            if bottom && !self.anchored_end.is_nan() && self.last_row_being_measured() {
                // One scroll, to where the row really ends: scrolling by
                // its estimate first would overshoot and be clamped back.
                self.anchored_end += kept;
                self.grew = grew;
                return 0.0;
            }
            let was = std::mem::replace(&mut self.anchored_end, end);
            // A bottom-aligned list opens at its end, without a scroll
            // command to pin and follow while its rows are measured.
            let opening = bottom && was.is_nan();
            // A gesture that owns the scroll keeps the list where the
            // user put it; the end it could not follow still counts, so
            // growth past the threshold during the hold stays unfollowed
            // on release too.
            if !opening && self.user_owns_scroll() {
                return 0.0;
            }
            let distance = was - (self.offset - kept);
            // Rows above the viewport shrinking while visible ones grow can
            // leave the end where it was and the offset short of it.
            // A negative distance is native overscroll, not a row falling
            // short of the end. Let the platform finish its drag and bounce
            // instead of sending a competing ScrollBy on every report.
            let settle = bottom && (0.0..=PIN_SLACK).contains(&distance);
            if !opening && (was.is_nan() || distance > threshold || (end <= was && !settle)) {
                return 0.0;
            }
            // A row growing under its own layout animation: the scroll
            // would land at once while the row slides open, so the content
            // above jumps. The list keeps its place, the row grows below
            // the viewport, as it does further from the end (#2218).
            if revealing && !opening && end > was {
                return 0.0;
            }
            let delta = end - self.offset;
            if grew && !opening && delta <= 0.0 {
                self.offset = end;
                return 0.0;
            }
            if self.follow_end_animated && self.follow_end.is_some() && !opening {
                if self.animating_to_end() {
                    // The scroll in flight lands at the end: a jump under it
                    // would cut it short.
                    return 0.0;
                }
                if !resized && delta >= self.viewport * ANIMATED_FOLLOW_STEP {
                    // The platform animates there from where the list is.
                    self.animated_end = true;
                    return 0.0;
                }
            }
            self.offset = end;
            return delta;
        }
        let end = self.own_end();
        let delta = if self.anchored_end.is_nan() {
            end - self.offset
        } else {
            end - self.anchored_end
        };
        self.anchored_end = end;
        self.offset += delta;
        delta
    }

    /// Whether the last [`ListState::anchor_end`] left the end to an animated
    /// scroll, once: the core pins the end and sends the scroll.
    pub(super) fn take_animated_end(&mut self) -> bool {
        std::mem::take(&mut self.animated_end)
    }

    /// An animated scroll to the end is in flight (`scrollToEnd` or a
    /// large step of the end followed with `follow_end_animated`).
    fn animating_to_end(&self) -> bool {
        matches!(
            self.pin,
            Some(Pin::Following {
                target: PinTarget::End,
                animating: true,
                ..
            })
        )
    }

    /// The last row is not measured yet but will be: the window reaches it.
    fn last_row_being_measured(&self) -> bool {
        let Some(last) = self.count.checked_sub(1) else {
            return false;
        };
        !self.sizes.items.contains_key(&last)
            && self.item_at(last) < self.natural_offset() + self.viewport + self.overscan()
    }

    /// The platform is about to scroll to `offset` (a command): the window
    /// follows it right away, and inverted lists anchor to it.
    pub(super) fn jump(&mut self, offset: f32) {
        self.offset = offset;
        if self.inverted {
            self.anchored_end = self.own_end();
        }
        self.dirty = true;
    }

    /// The content offset that shows item `index` at `view_position` (0:
    /// start of the viewport, 1: end) shifted by `view_offset`, clamped to
    /// the content.
    pub(super) fn offset_for_index(&self, index: u32, view_position: f32, view_offset: f32) -> f32 {
        let index = index.min(self.count.saturating_sub(1));
        let size = self.row_size(self.row_of(index));
        let at = self.to_content(self.item_at(index), size);
        let free = self.viewport - size;
        let offset = if self.inverted {
            // Mirrored like the inverted list itself.
            at - (1.0 - view_position) * free + view_offset
        } else {
            at - view_position * free - view_offset
        };
        let (min, max) = self.offset_limits();
        offset.clamp(min, max)
    }

    pub(super) fn end_offset(&self) -> f32 {
        if self.inverted {
            // Its end is at the top, under the leading inset.
            -self.inset.0
        } else if self.parent {
            // The list's end at the end of the viewport.
            let (min, max) = self.limits;
            (self.content_len() - self.viewport).clamp(min, max)
        } else {
            self.own_end()
        }
    }

    // --- Cells -------------------------------------------------------------

    pub(super) fn add_slot_cell(&mut self, slot: CellSlot, cell: u32) {
        self.parent_offsets_changed |= self.parent;
        let s = match slot {
            CellSlot::Item(s) => s as usize,
            CellSlot::Header => return self.set_extra(ExtraKind::Header, cell),
            CellSlot::Footer => return self.set_extra(ExtraKind::Footer, cell),
            CellSlot::Empty => return self.set_extra(ExtraKind::Empty, cell),
        };
        if s >= self.slots.len() {
            self.slots.resize(
                s + 1,
                Slot {
                    cell: u32::MAX,
                    index: None,
                    rendered: None,
                    requested: None,
                    placed: None,
                    stale: false,
                    views: 0,
                },
            );
        }
        self.slots[s].cell = cell;
        self.slots[s].stale = false;
        self.dirty = true;
    }

    fn set_extra(&mut self, kind: ExtraKind, cell: u32) {
        self.extras[kind as usize] = Extra { cell, size: 0.0 };
        self.dirty = true;
    }

    pub(super) fn remove_cell(&mut self, cell: u32) {
        self.parent_offsets_changed |= self.parent;
        for slot in &mut self.slots {
            if slot.cell == cell {
                slot.cell = u32::MAX;
                slot.rendered = None;
                slot.requested = None;
                slot.placed = None;
                slot.stale = false;
                self.dirty = true;
            }
        }
        for extra in &mut self.extras {
            if extra.cell == cell {
                *extra = Extra::NONE;
                self.dirty = true;
            }
        }
    }

    /// Item `index`'s cell is placed for it. True when it was placed for
    /// another item before, or never: it shows a new row there.
    pub(super) fn place(&mut self, index: u32) -> bool {
        let Some(&slot) = self.by_index.get(&index) else {
            return true;
        };
        let s = &mut self.slots[slot as usize];
        s.placed.replace(index) != Some(index)
    }

    /// Cell `cell` was moved out of sight: it shows no row's place.
    pub(super) fn unplace(&mut self, cell: u32) {
        if let Some(s) = self.slots.iter_mut().find(|s| s.cell == cell) {
            s.placed = None;
        }
    }

    pub(super) fn rendered(&mut self, cell: u32, index: u32) {
        if let Some(slot) = self.slots.iter_mut().find(|s| s.cell == cell) {
            self.parent_offsets_changed |= self.parent;
            slot.rendered = Some(index);
            self.dirty = true;
        }
    }

    // --- Window ------------------------------------------------------------

    /// Item range `first..=last` of rows overlapping the natural span
    /// `[start, end]`, or `None`.
    fn items_in(&self, start: f32, end: f32) -> Option<(u32, u32)> {
        if self.count == 0 {
            return None;
        }
        let body = self.blocks().body;
        if end < body || start > body + self.items_len() {
            return None;
        }
        let mut first_row = self.find_row((start - body).max(0.0) as f64);
        // Rows of no stride share their offset, and the largest row found
        // at one can sit after a row of no height that the window still
        // covers: the walk goes back to the first of them (#5905).
        while first_row > 0 && self.row_prefix(first_row - 1) == self.row_prefix(first_row) {
            first_row -= 1;
        }
        let last_row = self
            .find_row((end - body).max(0.0) as f64)
            .min(self.row_count() - 1);
        let first = first_row * self.columns;
        let last = ((last_row + 1) * self.columns - 1).min(self.count - 1);
        Some((first, last))
    }

    /// How far beyond the viewport, on each side, items stay rendered.
    fn overscan(&self) -> f32 {
        (self.viewport * OVERSCAN).min(self.max_overscan)
    }

    /// Cell `slot` was laid out with `views` native views in it.
    pub(super) fn cell_laid_out(&mut self, slot: u32, views: u32) {
        if let Some(s) = self.slots.get_mut(slot as usize) {
            s.views = views;
            self.cost_stale = true;
        }
    }

    /// Sets [`Self::max_overscan`] from what the rows the list shows cost:
    /// [`OVERSCAN_VIEWS`] spread over their views per point of the main
    /// axis, within [`MIN_OVERSCAN`]..=[`MAX_OVERSCAN`]. A cap within an
    /// eighth of [`MAX_OVERSCAN`] is [`MAX_OVERSCAN`], and a change of less
    /// than an eighth is kept out, so rows that vary a little do not move
    /// the window as they scroll by. Runs before the window is worked out,
    /// so a list's first window binds whole, as one did before rows were
    /// costed: the runtime's lists bind its overscan over their turns'
    /// budget, nearest the viewport first, and the cells laid out in the
    /// meantime set the cap the rest binds within.
    fn update_cost(&mut self) {
        if !self.cost_stale {
            return;
        }
        let (mut views, mut length) = (0u64, 0.0f64);
        for s in &self.slots {
            if let Some(i) = s.ready()
                && s.views > 0
                && let Some(&size) = self.sizes.items.get(&i)
            {
                views += u64::from(s.views);
                length += f64::from(size);
            }
        }
        // Cells laid out before they show their item or are measured count
        // once they do: their layout may not change then.
        if views == 0 {
            return;
        }
        self.cost_stale = false;
        // Items side by side share their row's length.
        let length = length / f64::from(self.columns.max(1));
        let cap = (f64::from(OVERSCAN_VIEWS) * length / views as f64) as f32;
        let cap = if cap > MAX_OVERSCAN * 7.0 / 8.0 {
            MAX_OVERSCAN
        } else {
            cap.max(MIN_OVERSCAN)
        };
        if (cap - self.max_overscan).abs() > self.max_overscan / 8.0 {
            log::debug!(
                "list overscan cap {:.0} pt: {views} views over {length:.0} pt of rows",
                cap
            );
            self.max_overscan = cap;
        }
    }

    /// The span of content (main axis, content coordinates) whose items
    /// are rendered: the viewport and the overscan around it.
    pub(super) fn render_window(&self) -> (f32, f32) {
        let overscan = self.overscan();
        (
            self.offset - overscan,
            self.offset + self.viewport + overscan,
        )
    }

    /// The span of content (main axis, content coordinates) where
    /// `update_window` currently binds items: the viewport and overscan with
    /// unused overscan near an end folded to the opposite side.
    pub(super) fn bound_window(&self) -> (f32, f32) {
        let (start, end) = self.item_window(self.natural_offset());
        if self.inverted {
            let len = self.content_len();
            (len - end, len - start)
        } else {
            let lead = self.leading();
            (start + lead, end + lead)
        }
    }

    /// The natural span whose items are bound with the viewport at `at`:
    /// the viewport and the overscan on each side. Near an end, the part of
    /// the overscan the items leave empty there (the list's start, a
    /// header) goes to the other side, at most the window's own length: the
    /// list keeps about as many cells wherever it is, so scrolling away from
    /// an end binds cells made in the idle frames before it rather than
    /// making new ones as it goes.
    fn item_window(&self, at: f32) -> (f32, f32) {
        let overscan = self.overscan();
        let (start, end) = (at - overscan, at + self.viewport + overscan);
        // In a page, the window is where the page's viewport meets the
        // list: what lies outside the list is the page's, not empty.
        if self.parent {
            return (start, end);
        }
        let body = self.blocks().body;
        // Past the items altogether (an offset the content shrank under,
        // not yet clamped), the window binds nothing there: moving the
        // overscan back would bind rows far from the viewport.
        if end < body || start > body + self.items_len() {
            return (start, end);
        }
        let length = end - start;
        let before = (body - start).clamp(0.0, length);
        let after = (end - (body + self.items_len())).clamp(0.0, length);
        (start - after, end + before)
    }

    /// The sticky item currently pinned to the viewport's start (or its
    /// sticky offset from it): the last one that starts before that.
    pub(super) fn active_sticky(&self) -> Option<u32> {
        if !self.sticky_enabled() {
            return None;
        }
        let at = self.natural_offset() + self.sticky_offset;
        let mut active = None;
        for &s in &self.sticky {
            if s >= self.count || self.item_at(s) > at {
                break;
            }
            active = Some(s);
        }
        active
    }

    /// Sticky items need one column and a list that is not inverted (as in
    /// React Native).
    pub(super) fn sticky_enabled(&self) -> bool {
        !self.sticky.is_empty() && self.columns == 1 && !self.inverted
    }

    /// The travel range of sticky item `index`: from where it reaches the
    /// sticky offset from the viewport's start to where the next sticky item
    /// pushes it out.
    ///
    /// In its parent's viewport, the range is in the offsets of the view
    /// around the list, and the last sticky item stops where its bottom
    /// meets the end of the list's content.
    pub(super) fn sticky_range(&self, index: u32, cell: u32, size: f32) -> StickyRange {
        let start = self.item_at(index) - self.sticky_offset;
        let next = self
            .sticky
            .get(self.sticky.partition_point(|&s| s <= index))
            .filter(|&&s| s < self.count);
        let end = match next {
            Some(&n) => (self.item_at(n) - size - self.sticky_offset).max(start),
            None if self.parent => {
                let end = self.blocks().total - self.main_padding().1;
                (end - size - self.sticky_offset).max(start)
            }
            None => f32::INFINITY,
        };
        if self.parent {
            let at = self.outer_start;
            return StickyRange {
                cell,
                start: at + start,
                end: at + end,
                offset: self.sticky_node,
                pinned: false,
            };
        }
        StickyRange {
            cell,
            start,
            end,
            offset: self.sticky_node,
            pinned: false,
        }
    }

    /// Recomputes the render window. `(slot, index)` bindings due now are
    /// pushed to `binds`: cells whose item moved, and new ones in the
    /// viewport or just ahead of it (all of them unless `paced`). Returns
    /// the load-more events to raise.
    pub(super) fn update_window(
        &mut self,
        binds: &mut Vec<(u32, u32)>,
        source_row: Option<u32>,
    ) -> Edges {
        self.update_cost();
        self.dirty = false;
        // Several splices can share one published source. Intermediate
        // indices no longer describe that source or the slot's current item.
        self.moved.retain(|&(slot, index)| {
            let s = &self.slots[slot as usize];
            s.index == Some(index) || (s.index.is_none() && s.requested == Some(index))
        });
        // Cells whose item moved: the runtime learns their new index (cheap:
        // the cell shows the same item) before anything else binds.
        binds.append(&mut self.moved);
        if self.count == 0 || (self.viewport <= 0.0 && source_row.is_none() && self.kept.is_empty())
        {
            // Opened empty: rows that come later bind whole.
            self.windowed |= self.count == 0;
            for slot in 0..self.slots.len() {
                self.unbind(slot as u32);
            }
            return Edges::default();
        }
        let at = self.natural_offset();
        let (start, end) = self.item_window(at);
        let range = (self.viewport > 0.0)
            .then(|| self.items_in(start, end))
            .flatten();
        let sticky = (self.viewport > 0.0)
            .then(|| self.active_sticky())
            .flatten();
        // And the one before it: scrolled back, it shows at once, pushed by
        // the pinned one, before a round of binding could render it.
        let before = sticky.and_then(|s| {
            self.sticky[..self.sticky.partition_point(|&p| p < s)]
                .last()
                .copied()
        });
        let kept = std::mem::take(&mut self.kept);
        let wanted = |i: u32| {
            range.is_some_and(|(f, l)| (f..=l).contains(&i))
                || sticky == Some(i)
                || before == Some(i)
                || source_row == Some(i)
                || kept.contains(&i)
        };

        for slot in 0..self.slots.len() as u32 {
            if let Some(i) = self.slots[slot as usize].index
                && !wanted(i)
            {
                self.unbind(slot);
            }
        }
        // First the items whose own cell is free and still shows them (the
        // window shrank and grew back: a dock showed and went, the window
        // was resized): they take it back as it is, nothing to make again.
        // Then the rest, each in any free cell. Cells that show no item of
        // their own (`Slot::stale`; data changes leave them, scrolling none)
        // show an item that went in the runtime's lists: those go first. A
        // component's list let their content go: those go last, after the
        // cells that still show an item, which are bound again rather than
        // made.
        let stale = (self.free.iter()).any(|&s| self.slots[s as usize].stale);
        let first = self.paced;
        let bind = |this: &mut Self, i: u32, own: bool| {
            if this.by_index.contains_key(&i) {
                return;
            }
            let slots = &this.slots;
            let shows = |s: &u32| {
                let s = &slots[*s as usize];
                s.rendered == Some(i) && s.requested == Some(i)
            };
            let own_slot = this.free.iter().rposition(shows);
            let slot = match own_slot {
                Some(at) => this.free.remove(at),
                None if own => return,
                None => match stale
                    .then(|| {
                        let mut free = this.free.iter();
                        free.rposition(|s| slots[*s as usize].stale == first)
                    })
                    .flatten()
                    .map(|at| this.free.remove(at))
                    .or_else(|| this.free.pop())
                {
                    Some(slot) => slot,
                    None => {
                        this.slots.push(Slot {
                            cell: u32::MAX,
                            index: None,
                            rendered: None,
                            requested: None,
                            placed: None,
                            stale: false,
                            views: 0,
                        });
                        this.slots.len() as u32 - 1
                    }
                },
            };
            this.slots[slot as usize].index = Some(i);
            if this.parent && this.slots[slot as usize].ready().is_some() {
                this.parent_offsets_changed = true;
            }
            this.by_index.insert(i, slot);
        };
        let count = self.count;
        let passes: &[bool] = if self.free.is_empty() {
            &[false]
        } else {
            &[true, false]
        };
        for &own in passes {
            if let Some((first, last)) = range {
                for i in first..=last {
                    bind(self, i, own);
                }
            }
            for s in [before, sticky, source_row].into_iter().flatten() {
                bind(self, s, own);
            }
            for &i in kept.iter().filter(|&&i| i < count) {
                bind(self, i, own);
            }
        }
        let (start, end) = self.urgent_span(at);
        // A list that costs its rows first binds its first window's
        // viewport alone, and goes round once for the overscan.
        let hold = self.cost_first
            && !std::mem::replace(&mut self.windowed, true)
            && range.is_some_and(|(first, last)| {
                (first..=last).any(|i| self.item_overlaps(i, at, at + self.viewport))
            });
        let new = binds.len();
        for slot in 0..self.slots.len() {
            let s = self.slots[slot];
            let Some(i) = s.index else { continue };
            if s.requested == Some(i) {
                continue;
            }
            if (!self.paced && !hold)
                || sticky == Some(i)
                || before == Some(i)
                || source_row == Some(i)
                || kept.contains(&i)
                || self.item_overlaps(i, start, end)
            {
                self.slots[slot].requested = Some(i);
                self.slots[slot].stale = false;
                binds.push((slot as u32, i));
            }
        }
        binds[new..].sort_unstable_by_key(|b| b.1);
        self.kept = kept;
        // The overscan binds the next round, once the viewport's rows are
        // laid out.
        self.dirty |= hold;
        if self.viewport <= 0.0 {
            return Edges::default();
        }

        let total = self.blocks().total;
        let near_end = at + self.viewport >= total - self.viewport * self.end_threshold;
        let mut edges = Edges::default();
        if near_end && self.load_more_at != Some(self.count) {
            self.load_more_at = Some(self.count);
            edges.end = true;
        }
        // Once per approach: again only after the viewport left the start,
        // or when the items changed while it stayed there (a page that did
        // not fill the threshold). Not where the list opens, unless the
        // user or a scroll command moved it.
        let near_start = at <= self.viewport * self.start_threshold;
        if !near_start {
            self.load_more_at_start = None;
        } else if self.moved_by_scroll && self.load_more_at_start != Some(self.count) {
            self.load_more_at_start = Some(self.count);
            edges.start = true;
        }
        edges
    }

    /// The span (natural coordinates) whose cells bind with the window:
    /// the viewport, and ahead of it in the scroll direction
    /// [`URGENT_STEPS`] steps (what the next frames of a fling show, by the
    /// time the rows bound now do). A step longer than the viewport is a
    /// jump: only the viewport.
    fn urgent_span(&self, at: f32) -> (f32, f32) {
        let step = self.lead.abs();
        let ahead = if step <= self.viewport {
            (URGENT_STEPS * step).min(self.overscan())
        } else {
            0.0
        };
        if self.lead > 0.0 {
            (at, at + self.viewport + ahead)
        } else {
            (at - ahead, at + self.viewport)
        }
    }

    /// Whether item `i`'s row overlaps `start..end` (natural coordinates).
    fn item_overlaps(&self, i: u32, start: f32, end: f32) -> bool {
        let top = self.item_at(i);
        top < end && top + self.row_size(self.row_of(i)) > start
    }

    /// Whether cells wait for [`Self::take_paced`].
    pub(super) fn has_paced(&self) -> bool {
        self.slots
            .iter()
            .any(|s| s.index.is_some() && s.index != s.requested)
    }

    /// Up to `max` of the cells waiting to bind, nearest the viewport first
    /// on the side the list scrolls towards, then the other side; pushed to
    /// `binds`. Returns how many. The engine takes one at a time (it checks
    /// its budget after each), so this picks the nearest by a scan of the
    /// slots instead of sorting them.
    pub(super) fn take_paced(&mut self, max: usize, binds: &mut Vec<(u32, u32)>) -> usize {
        let mut taken = 0;
        while taken < max {
            let Some((slot, i)) = self.nearest_waiting() else {
                break;
            };
            self.slots[slot as usize].requested = Some(i);
            self.slots[slot as usize].stale = false;
            binds.push((slot, i));
            taken += 1;
        }
        taken
    }

    /// The waiting cell [`Self::take_paced`] binds next: `(slot, index)`.
    fn nearest_waiting(&self) -> Option<(u32, u32)> {
        let at = self.natural_offset();
        let (top, bottom) = (at, at + self.viewport);
        let forward = self.lead >= 0.0;
        let mut best: Option<((bool, f32), u32, u32)> = None;
        for (slot, s) in self.slots.iter().enumerate() {
            let Some(i) = s.index else { continue };
            if s.requested == Some(i) {
                continue;
            }
            let start = self.item_at(i);
            let (distance, below) = if start >= bottom {
                (start - bottom, true)
            } else {
                let end = start + self.row_size(self.row_of(i));
                ((top - end).max(0.0), false)
            };
            // The side behind waits for the side ahead.
            let key = (below != forward, distance);
            if best.is_none_or(|(b, ..)| key.0.cmp(&b.0).then(key.1.total_cmp(&b.1)).is_lt()) {
                best = Some((key, slot as u32, i));
            }
        }
        best.map(|(_, slot, i)| (slot, i))
    }

    fn unbind(&mut self, slot: u32) {
        if self.parent && self.slots[slot as usize].ready().is_some() {
            self.parent_offsets_changed = true;
        }
        if let Some(i) = self.slots[slot as usize].index.take() {
            self.by_index.remove(&i);
            self.free.push(slot);
        }
    }

    /// The items `onPrefetch` reports after a window update: the
    /// [`PREFETCH_LOOKAHEAD`] rows just past the render window in the
    /// direction of travel (towards the end until the user scrolls back),
    /// less those the lookahead of the report before already held, as
    /// items `first..=last`. Two ranges when the lookahead grew on both
    /// sides of the last one; none while it stays (an idle list reports
    /// nothing) or at an end. A change of the items starts over, as indices
    /// may name other items now; rows added at the end do not.
    pub(super) fn prefetch(&mut self) -> [Option<(u32, u32)>; 2] {
        let lookahead = self.lookahead();
        let before = std::mem::replace(&mut self.prefetched, lookahead);
        let Some((first, last)) = lookahead else {
            return [None, None];
        };
        match before {
            Some((f, l)) if f <= last && first <= l => [
                (first < f).then(|| (first, f - 1)),
                (last > l).then(|| (l + 1, last)),
            ],
            _ => [Some((first, last)), None],
        }
    }

    /// The rows `onPrefetch` looks ahead to now, as items (`prefetch`).
    fn lookahead(&self) -> Option<(u32, u32)> {
        if self.count == 0 || self.viewport <= 0.0 {
            return None;
        }
        let (start, end) = self.item_window(self.natural_offset());
        let (first, last) = self.items_in(start, end)?;
        let (first_row, last_row) = (self.row_of(first), self.row_of(last));
        let rows = self.row_of(self.count - 1) + 1;
        let ahead = PREFETCH_LOOKAHEAD;
        let (from, to) = if self.lead < 0.0 {
            (first_row > 0).then(|| (first_row.saturating_sub(ahead), first_row - 1))?
        } else {
            (last_row + 1 < rows)
                .then(|| (last_row + 1, last_row.saturating_add(ahead).min(rows - 1)))?
        };
        Some((
            from * self.columns,
            (to.saturating_add(1).saturating_mul(self.columns) - 1).min(self.count - 1),
        ))
    }

    /// The viewable items under the list's viewability rules (React
    /// Native's `ViewabilityHelper`): `first..=last`, or `None`.
    pub(super) fn viewable_items(&self) -> Option<(u32, u32)> {
        let (start, end) = self.main_edges(&self.viewability.viewport_inset);
        let (start, end) = (start.max(0.0), end.max(0.0));
        let viewport = self.viewport - start - end;
        if viewport <= 0.0 {
            return None;
        }
        let top = self.natural_offset() + if self.inverted { end } else { start };
        let bottom = top + viewport;
        let (first, last) = self.items_in(top, bottom)?;
        let viewable = |row: u32| {
            let start = self.item_at(row * self.columns);
            let size = self.row_size(row);
            let end = start + size;
            if start >= top && end <= bottom {
                return true;
            }
            let pixels = (end.min(bottom) - start.max(top)).max(0.0);
            let (share, threshold) = match (
                self.viewability.view_area_coverage_threshold,
                self.viewability.item_visible_threshold,
            ) {
                (Some(t), _) => (pixels / viewport, t.0),
                (None, Some(t)) => (pixels / size.max(f32::EPSILON), t.0),
                (None, None) => return pixels > 0.0,
            };
            if threshold > 0.0 {
                share >= threshold
            } else {
                pixels > 0.0
            }
        };
        let (mut first_row, mut last_row) = (self.row_of(first), self.row_of(last));
        while first_row <= last_row && !viewable(first_row) {
            first_row += 1;
        }
        while last_row >= first_row && !viewable(last_row) {
            if last_row == 0 {
                return None;
            }
            last_row -= 1;
        }
        (first_row <= last_row).then(|| {
            (
                first_row * self.columns,
                ((last_row + 1) * self.columns - 1).min(self.count - 1),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        geometry::{Percentage, px},
        props::EdgeInsets,
    };

    fn list(count: u32, estimated: f32, viewport: f32) -> ListState {
        let mut l = ListState::new();
        l.set_estimated(estimated);
        l.set_count(count);
        l.viewport = viewport;
        l
    }

    #[test]
    fn appending_and_dropping_rows_matches_a_rebuild() {
        for columns in [1, 3] {
            let mut l = list(0, 30.0, 400.0);
            l.set_columns(columns);
            l.content.row_gap = px(4.0);
            let check = |l: &mut ListState| {
                let before: Vec<f64> = (0..=l.row_count()).map(|r| l.row_prefix(r)).collect();
                l.rebuild_offsets();
                for (r, &expected) in before.iter().enumerate() {
                    assert!((expected - l.row_prefix(r as u32)).abs() < 1e-6, "row {r}");
                }
            };
            for c in 1..40 {
                l.set_count(c);
                l.measured(c - 1, 20.0 + (c % 5) as f32 * 7.0);
                check(&mut l);
            }
            for _ in 0..10 {
                l.splice(l.count, 0, 2);
                check(&mut l);
            }
            for c in [55, 31, 30, 7, 0, 5] {
                l.set_count(c);
                check(&mut l);
            }
        }
    }

    #[test]
    fn window_covers_viewport_plus_overscan() {
        let mut l = list(1000, 50.0, 400.0);
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        // [0, 800], and the overscan the start leaves empty below it:
        // [0, 1200] at 50 per item -> items 0..=24.
        assert_eq!(binds.len(), 25);
        assert_eq!(binds[0], (0, 0));

        // Scroll down a screen: items scrolled far above are recycled.
        l.offset = 2000.0;
        binds.clear();
        l.update_window(&mut binds, None);
        let indices: Vec<u32> = binds.iter().map(|b| b.1).collect();
        assert_eq!(indices.first(), Some(&32));
        assert_eq!(indices.last(), Some(&56));
        // The cells made at the start are all there is: none were made.
        assert_eq!(l.slots.len(), 25);

        // At the end, the overscan past it goes before the viewport.
        l.offset = 1000.0 * 50.0 - 400.0;
        binds.clear();
        l.update_window(&mut binds, None);
        let indices: Vec<u32> = binds.iter().map(|b| b.1).collect();
        assert_eq!(indices.first(), Some(&976));
        assert_eq!(indices.last(), Some(&999));
        assert_eq!(l.slots.len(), 25);
    }

    /// A tall desktop list (#5523: a 4K window, a table zoomed out to a
    /// 3300 pt list of 26 pt rows) keeps at most [`MAX_OVERSCAN`] on each
    /// side, not two more viewports: at the end it binds the viewport and
    /// the capped overscan folded before it, not all 300 rows.
    #[test]
    fn tall_viewport_caps_overscan() {
        let mut l = list(300, 26.0, 3300.0);
        l.offset = 300.0 * 26.0 - 3300.0;
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        // 3300 + 2 * 1000 = 5300 pt -> about 204 rows, not 300.
        let n = binds.len();
        assert!((200..=210).contains(&n), "{n} rows bound");
        assert_eq!(binds.iter().map(|b| b.1).max(), Some(299));
        // Every visible row is bound.
        let first_visible = (l.offset / 26.0) as u32;
        assert!(binds.iter().any(|b| b.1 == first_visible));

        // A phone-sized list keeps a full viewport each side.
        let l = list(1000, 50.0, 800.0);
        assert_eq!(l.render_window(), (-800.0, 1600.0));
    }

    /// The overscan follows what the rows cost. A list's first window
    /// binds whole, as before rows were costed; rows of a few views keep
    /// it. Once costly rows are laid out the cap comes down (to
    /// [`MIN_OVERSCAN`] at least): a paced list's overscan still waiting
    /// binds within it and no cell is made past it, and a list that bound
    /// its whole window at once keeps those cells for recycling, unless it
    /// costs its rows first. A cheaper row raises the cap again; small
    /// changes keep it.
    #[test]
    fn costly_rows_lower_the_overscan_cap() {
        // 1000 rows of 50 pt in a 2000 pt viewport at 10000: rows 200..=239
        // in view. Cells are made, render and are laid out with `views`.
        let lay_out = |l: &mut ListState, binds: &mut Vec<(u32, u32)>, views: u32| {
            for (slot, index) in binds.drain(..) {
                l.add_slot_cell(CellSlot::Item(slot), 100 + slot);
                l.rendered(100 + slot, index);
                l.measured(index, 50.0);
                l.cell_laid_out(slot, views);
            }
        };
        let window = |l: &ListState| {
            let mut rows: Vec<u32> = l.slots.iter().filter_map(|s| s.index).collect();
            rows.sort_unstable();
            (rows[0], *rows.last().unwrap(), rows.len())
        };
        // Cells the runtime made: a slot assigned but never asked for has
        // none.
        let cells = |l: &ListState| l.slots.iter().filter(|s| s.cell != u32::MAX).count();
        let new = |paced: bool| {
            let mut l = ListState::new();
            l.set_estimated(50.0);
            l.set_count(1000);
            l.viewport = 2000.0;
            l.offset = 10_000.0;
            l.paced = paced;
            l
        };
        let mut binds = Vec::new();

        // Bound at once: the whole 1000 pt each side, 9000..13000 -> rows
        // 180..=260. Rows of 3 views (0.06 a point, under the budget) keep
        // it.
        let mut l = new(false);
        l.update_window(&mut binds, None);
        assert_eq!(binds.len(), 81);
        lay_out(&mut l, &mut binds, 3);
        l.update_window(&mut binds, None);
        assert!(binds.is_empty());
        assert_eq!((window(&l), cells(&l)), ((180, 260, 81), 81));

        // Paced: the viewport binds with the window, the overscan waits.
        // Rows of 60 views (1.2 a point) cap it at 512 / 1.2 = 426.7 pt,
        // 9573..12427 -> rows 191..=248: what still waits binds within it,
        // and no cell is made past it.
        let mut l = new(true);
        l.update_window(&mut binds, None);
        let mut bound: Vec<u32> = binds.iter().map(|b| b.1).collect();
        bound.sort_unstable();
        assert_eq!(bound, (200..240).collect::<Vec<_>>());
        assert!(l.has_paced());
        lay_out(&mut l, &mut binds, 60);
        l.update_window(&mut binds, None);
        while l.take_paced(16, &mut binds) > 0 {}
        lay_out(&mut l, &mut binds, 60);
        assert_eq!((window(&l), cells(&l)), ((191, 248, 58), 58));

        // Rows of 500 views (10 a point, 51 pt) stop at the 200 pt floor:
        // 9800..12200 -> rows 196..=244.
        for slot in 0..l.slots.len() as u32 {
            l.cell_laid_out(slot, 500);
        }
        l.update_window(&mut binds, None);
        assert_eq!(window(&l), (196, 244, 49));
        // Rows of 3 views again: the whole window comes back.
        for slot in 0..l.slots.len() as u32 {
            l.cell_laid_out(slot, 3);
        }
        l.update_window(&mut binds, None);
        while l.take_paced(16, &mut binds) > 0 {}
        lay_out(&mut l, &mut binds, 3);
        assert_eq!(window(&l), (180, 260, 81));
        // Rows of 28 views (914 pt) are within an eighth of the most: the
        // whole window stays.
        for slot in 0..l.slots.len() as u32 {
            l.cell_laid_out(slot, 28);
        }
        l.update_window(&mut binds, None);
        assert_eq!(window(&l), (180, 260, 81));

        // Bound at once, then costed: the window narrows to the cap, and
        // the cells made for the whole one stay for recycling. 61 views
        // (419.7 pt) is within an eighth of 426.7: the window stays.
        let mut l = new(false);
        l.update_window(&mut binds, None);
        lay_out(&mut l, &mut binds, 60);
        l.update_window(&mut binds, None);
        assert_eq!((window(&l), cells(&l)), ((191, 248, 58), 81));
        for slot in 0..l.slots.len() as u32 {
            l.cell_laid_out(slot, 61);
        }
        l.update_window(&mut binds, None);
        assert_eq!(window(&l), (191, 248, 58));

        // Cells laid out before they show their item cost nothing then, and
        // count once they show it, with no layout in between.
        let mut l = new(true);
        l.update_window(&mut binds, None);
        for &(slot, _) in &binds {
            l.add_slot_cell(CellSlot::Item(slot), 100 + slot);
            l.cell_laid_out(slot, 60);
        }
        let mut waiting = Vec::new();
        l.update_window(&mut waiting, None);
        assert_eq!(window(&l), (180, 260, 81));
        for (slot, index) in binds.drain(..) {
            l.rendered(100 + slot, index);
            l.measured(index, 50.0);
        }
        l.update_window(&mut binds, None);
        assert_eq!(window(&l), (191, 248, 58));

        // A list that costs its rows first (a Rust component's) binds its
        // first window's viewport alone and goes round once: the overscan
        // binds the next round within the cap the viewport's rows set, and
        // no cell is made past it.
        let viewport_first = |l: &mut ListState, binds: &mut Vec<(u32, u32)>| {
            l.cost_first = true;
            l.update_window(binds, None);
            let mut bound: Vec<u32> = binds.iter().map(|b| b.1).collect();
            bound.sort_unstable();
            assert_eq!(bound, (200..240).collect::<Vec<_>>());
            assert!(l.dirty, "it goes round for the overscan");
        };
        let mut l = new(false);
        viewport_first(&mut l, &mut binds);
        lay_out(&mut l, &mut binds, 60);
        l.update_window(&mut binds, None);
        lay_out(&mut l, &mut binds, 60);
        assert_eq!((window(&l), cells(&l)), ((191, 248, 58), 58));
        // Rows of a few views get the whole window the same round.
        let mut l = new(false);
        viewport_first(&mut l, &mut binds);
        lay_out(&mut l, &mut binds, 3);
        l.update_window(&mut binds, None);
        lay_out(&mut l, &mut binds, 3);
        assert_eq!((window(&l), cells(&l)), ((180, 260, 81), 81));
        // It holds once: rows not laid out by the next round leave the
        // whole window to bind.
        let mut l = new(false);
        viewport_first(&mut l, &mut binds);
        binds.clear();
        l.update_window(&mut binds, None);
        assert_eq!(binds.len(), 41);
        assert!(!l.dirty);
        // Only the first window holds: a list that opened with no rows binds
        // the rows that come later whole, as before.
        let mut l = new(false);
        l.cost_first = true;
        l.set_count(0);
        binds.clear();
        l.update_window(&mut binds, None);
        assert!(binds.is_empty());
        l.set_count(1000);
        l.update_window(&mut binds, None);
        assert_eq!(binds.len(), 81);
        assert!(!l.dirty);
    }

    #[test]
    fn a_row_of_no_height_at_the_start_stays_in_the_window() {
        // A heading measured at no height (its content has not arrived): the
        // row after it shares its offset, and the largest row found at that
        // offset is the later one (#5905). The window still covers the
        // heading, and its cell is there to grow when content arrives.
        let mut l = list(4, 32.0, 400.0);
        l.set_columns(1);
        l.measured(0, 0.0);
        let window = |l: &ListState| {
            let (start, end) = l.item_window(l.natural_offset());
            l.items_in(start, end).unwrap()
        };
        assert_eq!(window(&l).0, 0);
        // Content arrives: the heading grows and pushes the rows below it.
        l.measured(0, 32.0);
        assert_eq!(window(&l).0, 0);
        assert!((l.rows_total() - (32.0 * 4.0 + 3.0 * l.main_gap() as f64)).abs() < 1e-6);
    }

    /// Content shrunk under the offset (a terminal's rows going from 24 to
    /// 5 before the offset is clamped) leaves the window past the items:
    /// it binds none rather than taking the overscan back to the start,
    /// which would bind rows far from the viewport for the scroll anchor
    /// to keep in place.
    #[test]
    fn window_past_the_items_binds_none() {
        let mut l = list(24, 18.0, 90.0);
        l.offset = 342.0;
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        assert!(!binds.is_empty());
        l.set_count(5);
        binds.clear();
        l.update_window(&mut binds, None);
        assert!(binds.is_empty(), "{binds:?}");
    }

    /// A header at the top leaves the window's overscan above empty and
    /// part of the viewport too: the window takes as much more below, so
    /// scrolling past the header binds the cells it made rather than making
    /// new ones.
    #[test]
    fn window_keeps_its_cells_past_a_header() {
        let mut l = list(1000, 50.0, 400.0);
        l.extras[0].cell = 0;
        l.extras[0].size = 300.0;
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        // Rows from 300 to 300 + 1200: items 0..=24.
        assert_eq!(binds.len(), 25);
        for offset in [100.0, 400.0, 800.0, 1500.0, 3000.0] {
            l.offset = offset;
            binds.clear();
            l.update_window(&mut binds, None);
            assert!(l.slots.len() <= 26, "{offset}: {}", l.slots.len());
        }
    }

    /// Content that shrank under the offset (a footer giving way to a new
    /// row) ends the viewport where the scroll view clamps it: a new row
    /// below that end is not above the viewport and does not anchor
    /// (#3925).
    #[test]
    fn row_below_the_end_of_shrunk_content_does_not_anchor() {
        let mut l = list(1, 50.0, 145.0);
        l.add_slot_cell(CellSlot::Footer, 8);
        l.measured_extra(ExtraKind::Footer, 235.0);
        assert_eq!(l.measured(0, 60.0), 0.0);
        l.offset = 150.0;
        l.set_count(2);
        // The footer shrinks, then the new row is measured: the content
        // ends at 60 + 129 + 40 = 229, so the list can reach 84, above
        // the new row's start.
        assert_eq!(l.measured_extra(ExtraKind::Footer, 40.0), 0.0);
        assert_eq!(l.measured(1, 129.0), 0.0);
        assert_eq!(l.blocks().total, 229.0);
    }

    #[test]
    fn measurements_shift_offsets_and_anchor_above_viewport() {
        let mut l = list(100, 50.0, 400.0);
        l.offset = 1000.0;
        // Item 0 is above the viewport: growing it must scroll by the same.
        assert_eq!(l.measured(0, 80.0), 30.0);
        assert_eq!(l.item_at(1), 80.0);
        assert_eq!(l.blocks().total, 100.0 * 50.0 + 30.0);
        // Item 30 is in view: no anchoring.
        assert_eq!(l.measured(30, 10.0), 0.0);
    }

    /// Rows above the viewport measured in one layout, in any order: each
    /// is judged against where the viewport will be once the rows measured
    /// before it moved it, so all of them keep the visible rows in place.
    #[test]
    fn rows_measured_above_the_viewport_together_all_anchor() {
        for order in [[47, 48, 49], [49, 48, 47], [48, 49, 47]] {
            let mut l = list(100, 50.0, 400.0);
            l.offset = 2500.0;
            // Item 50 starts the viewport.
            assert_eq!(l.item_at(50), 2500.0);
            let scroll: f32 = order.iter().map(|&i| l.measured(i, 200.0)).sum();
            assert_eq!(scroll, 450.0, "{order:?}");
            l.offset += scroll;
            l.anchor_end(scroll);
            assert_eq!(l.item_at(50) - l.natural_offset(), 0.0, "{order:?}");
        }
    }

    /// Where item `i` starts in the viewport.
    fn in_viewport(l: &ListState, i: u32) -> f32 {
        l.item_at(i) - l.natural_offset()
    }

    /// A list loading at its start, scrolled to it with its header (or
    /// padding) in view, gets a page prepended: the first row stays where
    /// it was, and so it does once the new rows that land in view above it
    /// are measured, in any order.
    #[test]
    fn rows_prepended_into_view_keep_the_row_below_them_when_measured() {
        for header in [160.0, 0.0] {
            for offset in [0.0, 13.0] {
                for order in [[17, 18, 19], [19, 18, 17], [18, 17, 19]] {
                    let mut l = list(20, 50.0, 650.0);
                    l.loads_at_start = true;
                    l.extras[0].cell = 0;
                    l.extras[0].size = header;
                    for i in 0..20 {
                        measure(&mut l, i, 100.0);
                    }
                    l.offset = offset;
                    let case = format!("header {header}, offset {offset}, {order:?}");
                    let before = in_viewport(&l, 0);
                    l.splice(0, 0, 20);
                    l.take_splice_anchor();
                    assert_eq!(in_viewport(&l, 20), before, "{case}");
                    // The new rows in view first, then the rest above.
                    for i in order.into_iter().chain((0..17).rev()) {
                        measure(&mut l, i, 100.0);
                    }
                    assert_eq!(in_viewport(&l, 20), before, "{case}");
                }
            }
        }
    }

    /// A row inserted below the first row in view (a section expanding
    /// under it) is not above the rows being read: measured, it keeps that
    /// row and pushes the rows below it down.
    #[test]
    fn a_row_inserted_below_the_first_row_in_view_pushes_the_rows_below() {
        // Row 10 starts the viewport; at 1030 it is cut, and row 11 starts
        // in view 70 points down.
        for (offset, first) in [(1000.0, 10), (1030.0, 11)] {
            let mut l = list(20, 50.0, 650.0);
            for i in 0..20 {
                measure(&mut l, i, 100.0);
            }
            l.offset = offset;
            let top = in_viewport(&l, first);
            l.splice(first + 1, 0, 1);
            l.take_splice_anchor();
            measure(&mut l, first + 1, 100.0);
            assert_eq!(in_viewport(&l, first), top, "{offset}");
            assert_eq!(in_viewport(&l, first + 2), top + 200.0, "{offset}");
        }
    }

    /// Opened with nothing measured, the rows in view measure without
    /// scrolling: none of them was put above a row being read.
    #[test]
    fn rows_measured_in_view_on_first_layout_do_not_scroll() {
        let mut l = list(20, 50.0, 650.0);
        l.loads_at_start = true;
        l.extras[0].cell = 0;
        l.extras[0].size = 160.0;
        let scroll: f32 = [3, 0, 2, 1, 4, 5]
            .map(|i| measure(&mut l, i, 100.0))
            .iter()
            .sum();
        assert_eq!(scroll, 0.0);
        assert_eq!(in_viewport(&l, 0), 160.0);
    }

    /// A scroll command from the app (here to the new first row) ends
    /// keeping the row rows were prepended above: the new rows measured
    /// where it lands do not scroll, so they do not fight the command.
    #[test]
    fn a_scroll_command_ends_keeping_the_row_rows_were_prepended_above() {
        let mut l = list(20, 50.0, 650.0);
        l.loads_at_start = true;
        l.extras[0].cell = 0;
        l.extras[0].size = 160.0;
        for i in 0..20 {
            measure(&mut l, i, 100.0);
        }
        l.splice(0, 0, 20);
        l.take_splice_anchor();
        let target = PinTarget::Index {
            index: 0,
            view_position: 0.0,
            view_offset: 0.0,
        };
        let offset = l.target_offset(target);
        l.pin(Some(target), offset, false, false);
        l.jump(offset);
        for i in 0..5 {
            assert_eq!(measure(&mut l, i, 100.0), 0.0, "{i}");
        }
    }

    /// Once the user scrolls, rows prepended before no longer count as put
    /// above a row being read: measured in view, they push the rows below.
    #[test]
    fn a_scroll_ends_keeping_the_row_rows_were_prepended_above() {
        let mut l = list(20, 50.0, 650.0);
        l.loads_at_start = true;
        l.extras[0].cell = 0;
        l.extras[0].size = 160.0;
        for i in 0..20 {
            measure(&mut l, i, 100.0);
        }
        l.splice(0, 0, 20);
        l.take_splice_anchor();
        let offset = l.offset;
        l.reported(offset - 300.0, 0);
        let before = in_viewport(&l, 20);
        assert_eq!(measure(&mut l, 19, 100.0), 0.0);
        assert_eq!(in_viewport(&l, 20), before + 50.0);
    }

    /// Measures item `i` as a layout does: scrolls by what keeps the
    /// visible rows in place.
    fn measure(l: &mut ListState, i: u32, size: f32) -> f32 {
        let scroll = l.measured(i, size);
        l.offset += scroll;
        l.anchor_end(scroll);
        scroll
    }

    /// A row the viewport's start cuts through, measured for the first
    /// time, counts as above the visible rows, as for a change of the items
    /// ([`ListState::reading_anchor`]): measured smaller or larger than its
    /// estimate, the first row that starts in view stays where it is.
    #[test]
    fn a_row_cut_by_the_viewport_measured_keeps_the_rows_below() {
        for (size, scroll) in [(46.0, -4.0), (80.0, 30.0)] {
            // Row 20 at the top with 30 of its 50 points scrolled past; row
            // 21 starts 20 points down.
            let mut l = list(100, 50.0, 400.0);
            l.offset = 1030.0;
            assert_eq!(measure(&mut l, 20, size), scroll, "{size}");
            assert_eq!(l.item_at(21) - l.offset, 20.0, "{size}");
        }
        // A row inserted right after the cut row (now above the viewport,
        // the rows below kept in place) is cut in turn, and measured
        // smaller than its estimate: the rows below still stay.
        let mut l = with_cells(100, 1030.0);
        l.splice(21, 0, 1);
        l.take_splice_anchor();
        assert_eq!(l.item_at(22) - l.offset, 20.0);
        assert!(l.item_at(21) < l.offset);
        assert_eq!(measure(&mut l, 21, 46.0), -4.0);
        assert_eq!(l.item_at(22) - l.offset, 20.0);
    }

    /// A row the viewport's start cuts through that was measured before
    /// is being read: measured again (its content changed), it keeps its
    /// start and the rows below it move.
    #[test]
    fn a_measured_row_cut_by_the_viewport_keeps_its_start() {
        let mut l = list(100, 50.0, 400.0);
        measure(&mut l, 20, 50.0);
        l.offset = 1010.0;
        assert_eq!(measure(&mut l, 20, 180.0), 0.0);
        assert_eq!(l.item_at(20) - l.offset, -10.0);
        assert_eq!(l.item_at(21) - l.offset, 170.0);
    }

    #[test]
    fn rows_measured_in_or_below_the_first_row_in_view_move_the_rows_below() {
        // A row whole in view: the rows below it move.
        let mut l = list(100, 50.0, 400.0);
        l.offset = 1030.0;
        assert_eq!(measure(&mut l, 22, 30.0), 0.0);
        assert_eq!(l.item_at(21) - l.offset, 20.0);
        assert_eq!(l.item_at(23) - l.offset, 100.0);
        // At its start the list stays there.
        let mut l = list(100, 50.0, 400.0);
        assert_eq!(measure(&mut l, 0, 30.0), 0.0);
        assert_eq!((l.offset, l.item_at(1)), (0.0, 30.0));
        // A row starting at the viewport's start, a pixel's rounding away,
        // shows whole: the rows below it move.
        let mut l = list(100, 50.0, 400.0);
        l.offset = 1000.5;
        assert_eq!(measure(&mut l, 20, 46.0), 0.0);
        assert_eq!(l.item_at(21) - l.offset, 45.5);
        // A row taller than the viewport, no row starting in view: it is
        // the anchor itself, and the rows below it move.
        let mut l = list(100, 50.0, 400.0);
        measure(&mut l, 20, 600.0);
        l.offset = 1100.0;
        assert_eq!(measure(&mut l, 20, 550.0), 0.0);
        assert_eq!((l.offset, l.item_at(21)), (1100.0, 1550.0));
    }

    #[test]
    fn load_more_fires_once_per_count() {
        let mut l = list(10, 50.0, 400.0);
        let mut binds = Vec::new();
        assert!(
            l.update_window(&mut binds, None).end,
            "500 px of content in a 400 px viewport"
        );
        assert!(!l.update_window(&mut binds, None).end);
        l.set_count(20);
        l.offset = 600.0;
        assert!(l.update_window(&mut binds, None).end);
    }

    #[test]
    fn load_more_at_start_fires_once_per_approach_after_a_scroll() {
        let mut l = list(100, 50.0, 400.0);
        let mut binds = Vec::new();
        // Where the list opens is not an approach.
        assert!(!l.update_window(&mut binds, None).start);
        // The user scrolls away, then back within a viewport of the start.
        l.reported(2000.0, 0);
        assert!(!l.update_window(&mut binds, None).start);
        l.reported(300.0, 0);
        assert!(l.update_window(&mut binds, None).start);
        // Once: scrolling on near the start fires nothing more.
        l.reported(100.0, 0);
        assert!(!l.update_window(&mut binds, None).start);
        // A page arrives at the start: the visible rows keep their place,
        // still within the threshold, so the list asks again.
        l.splice(0, 0, 2);
        assert_eq!(l.offset, 200.0);
        assert!(l.update_window(&mut binds, None).start);
        assert!(!l.update_window(&mut binds, None).start);
        // Out and back in: a new approach.
        l.reported(1500.0, 0);
        assert!(!l.update_window(&mut binds, None).start);
        l.reported(0.0, 0);
        assert!(l.update_window(&mut binds, None).start);
        // The threshold, in viewports.
        let mut t = list(100, 50.0, 400.0);
        t.start_threshold = 0.25;
        t.reported(150.0, 0);
        assert!(!t.update_window(&mut binds, None).start);
        t.reported(100.0, 0);
        assert!(t.update_window(&mut binds, None).start);
    }

    #[test]
    fn load_more_at_start_fires_where_a_scroll_command_lands() {
        // `initialScrollIndex` near the start: the app put the list there.
        let mut l = list(100, 50.0, 400.0);
        let target = PinTarget::Index {
            index: 2,
            view_position: 0.0,
            view_offset: 0.0,
        };
        let offset = l.target_offset(target);
        l.pin(Some(target), offset, false, false);
        l.jump(offset);
        let mut binds = Vec::new();
        assert!(l.update_window(&mut binds, None).start);
    }

    #[test]
    fn bottom_aligned_lists_stay_at_their_end_as_rows_above_are_measured() {
        let mut l = list(100, 50.0, 400.0);
        l.set_alignment(ListAlignment::Bottom);
        l.anchor_end(0.0);
        let end = l.content_len() - 400.0;
        assert_eq!(l.offset, end);
        // A row above the viewport comes out shorter and a visible one taller,
        // by the same amount: the end stays, and the offset must too.
        let kept = l.measured(50, 30.0);
        assert_eq!(kept, -20.0);
        assert_eq!(l.measured(99, 70.0), 0.0);
        l.offset += kept;
        let scroll = l.anchor_end(kept);
        assert_eq!(l.content_len() - 400.0, end);
        assert_eq!(kept + scroll, 0.0);
        assert_eq!(l.offset, end);
        // A kept move while the appended last row is being measured does not
        // lose the end either.
        l.splice(100, 0, 1);
        l.take_splice_anchor();
        let kept = l.measured(51, 30.0);
        l.offset += kept;
        assert_eq!(l.anchor_end(kept), 0.0, "waits for the row's real size");
        l.measured(100, 34.0);
        assert_eq!(l.anchor_end(0.0), 34.0);
        assert_eq!(l.offset, l.content_len() - 400.0);
        // Scrolled up, the same measurements leave it where the user put it.
        let up = l.content_len() - 400.0 - 500.0;
        l.reported(up, 0);
        let kept = l.measured(52, 30.0);
        l.offset += kept;
        assert_eq!(l.anchor_end(kept), 0.0);
        assert_eq!(l.offset, up + kept);
    }

    /// An animated follow of the end is for content growing; rows that
    /// reflow because the list's own size changed move the end too, and
    /// the list follows that at once, not with a scroll that drifts on after
    /// the layout settled.
    #[test]
    fn animated_follow_end_skips_the_step_of_the_lists_own_resize() {
        for (resized, animated) in [(false, true), (true, false)] {
            let mut l = list(100, 50.0, 400.0);
            l.set_follow_end(Some(40.0), true);
            l.offset = l.content_len() - 400.0;
            l.anchor_end(0.0);
            // The last row grows by more than a quarter of the viewport.
            assert_eq!(l.measured(99, 250.0), 0.0);
            l.resized = resized;
            let scroll = l.anchor_end(0.0);
            assert_eq!(l.take_animated_end(), animated, "{resized}");
            assert_eq!(scroll, if resized { 200.0 } else { 0.0 }, "{resized}");
            assert!(!l.resized);
        }
    }

    #[test]
    fn bottom_aligned_lists_rest_at_their_end() {
        let on_screen = |l: &ListState, i: u32| l.to_content(l.item_at(i), 50.0) - l.offset;
        let mut l = list(100, 50.0, 400.0);
        l.set_alignment(ListAlignment::Bottom);
        // Opens at the end, its window there in the same commit.
        assert_eq!(l.anchor_end(0.0), 4600.0);
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        assert!(binds.iter().any(|&(_, i)| i == 99));
        assert!(!binds.iter().any(|&(_, i)| i == 0));
        // Appending moves no row in the content: one scroll follows.
        let row = l.to_content(l.item_at(90), 50.0);
        l.splice(100, 0, 1);
        assert_eq!(l.take_splice_anchor(), 0.0);
        assert_eq!(l.anchor_end(0.0), 0.0, "waits for the row's real size");
        assert_eq!(l.measured(100, 34.0), 0.0);
        assert_eq!(l.anchor_end(0.0), 34.0);
        assert_eq!(l.to_content(l.item_at(90), 50.0), row);
        // So does the last row growing (a reply streaming in).
        let anchor = l.measured(100, 80.0);
        assert_eq!(anchor + l.anchor_end(0.0), 46.0);
        assert_eq!(l.to_content(l.item_at(90), 50.0), row);
        // Older rows above the viewport leave what shows in place.
        let before = on_screen(&l, 95);
        l.splice(0, 0, 10);
        let scrolled = l.take_splice_anchor();
        assert_eq!(scrolled, 500.0);
        assert_eq!(l.anchor_end(0.0), 0.0);
        assert_eq!(on_screen(&l, 105), before);
        // Scrolled up, growth below leaves it alone; back at the end, it
        // follows again.
        let end = l.content_len() - 400.0;
        l.reported(end - 500.0, 0);
        l.splice(l.count, 0, 1);
        l.take_splice_anchor();
        assert_eq!(l.anchor_end(0.0), 0.0);
        l.measured(l.count - 1, 50.0);
        l.anchor_end(0.0);
        l.reported(l.content_len() - 400.0, 0);
        l.splice(l.count, 0, 1);
        l.take_splice_anchor();
        assert_eq!(l.anchor_end(0.0), 0.0);
        l.measured(l.count - 1, 50.0);
        assert_eq!(l.anchor_end(0.0), 50.0);
        // A page too long for the window to reach its last row follows by
        // the estimate, or the row would never be measured.
        l.splice(l.count, 0, 100);
        assert_eq!(l.anchor_end(0.0), 5000.0);
    }

    #[test]
    fn a_growing_viewport_scrolls_a_bottom_aligned_list_only_forward() {
        let at_end = || {
            let mut l = list(100, 50.0, 400.0);
            l.set_alignment(ListAlignment::Bottom);
            for i in 0..100 {
                l.measured(i, 50.0);
            }
            l.anchor_end(0.0);
            l.viewport = 700.0;
            l.grew = true;
            l
        };
        // The platform clamps to the nearer end.
        let mut l = at_end();
        assert_eq!((l.anchor_end(0.0), l.offset), (0.0, 4300.0));
        // As it does once a last row appended meanwhile has its real size.
        let mut l = at_end();
        l.splice(100, 0, 1);
        assert_eq!(l.anchor_end(0.0), 0.0, "waits for the row's real size");
        l.measured(100, 120.0);
        assert_eq!((l.anchor_end(0.0), l.offset), (0.0, 4420.0));
        // Rows above the viewport that shrank by more than it grew leave the
        // offset short of the end: nothing clamps it there.
        let mut l = at_end();
        l.viewport = 410.0;
        let kept = l.measured(50, 10.0);
        l.measured(99, 80.0);
        l.offset += kept;
        assert_eq!(kept, -40.0);
        assert_eq!((l.anchor_end(kept), l.offset), (20.0, 4580.0));
        // Later content that shrinks scrolls as before.
        l.measured(99, 50.0);
        assert_eq!(l.anchor_end(0.0), -30.0);
    }

    #[test]
    fn bottom_aligned_list_preserves_native_bottom_bounce() {
        let mut l = list(20, 50.0, 400.0);
        l.set_alignment(ListAlignment::Bottom);
        l.follow_end = Some(80.0);
        for i in 0..20 {
            l.measured(i, 50.0);
        }
        l.anchor_end(0.0);
        // UIKit reports offsets beyond the end during a drag and spring back.
        // Layout must not send a competing scroll back to the content edge.
        for overshoot in [0.25, 10.0, 30.0, 60.0, 30.0, 10.0, 0.25, 0.0] {
            l.reported(600.0 + overshoot, 0);
            assert_eq!(l.anchor_end(0.0), 0.0, "overshoot {overshoot}");
            assert_eq!(l.offset, 600.0 + overshoot);
        }
    }

    #[test]
    fn bottom_aligned_lists_keep_short_content_at_the_bottom() {
        let mut l = list(2, 50.0, 400.0);
        l.set_alignment(ListAlignment::Bottom);
        assert_eq!(l.anchor_end(0.0), 0.0);
        assert_eq!(l.content_len(), 400.0);
        assert_eq!(l.to_content(l.item_at(0), 50.0), 300.0);
        assert_eq!(l.to_content(l.item_at(1), 50.0), 350.0);
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        assert_eq!(binds.len(), 2);
        // A row more: they rise, with nothing to scroll.
        l.splice(2, 0, 1);
        assert_eq!(l.anchor_end(0.0), 0.0);
        assert_eq!(l.to_content(l.item_at(0), 50.0), 250.0);
    }

    #[test]
    fn lists_under_a_content_inset_follow_their_end() {
        // Under a bar it scrolls beneath: offsets start at minus the
        // leading inset, where content too short to scroll rests.
        let mut l = list(2, 50.0, 956.0);
        l.follow_end = Some(80.0);
        l.inset = (116.0, 0.0);
        assert_eq!(l.measured(0, 176.0), 0.0);
        assert_eq!(l.measured(1, 176.0), 0.0);
        l.reported(-116.0, 0);
        assert_eq!(l.anchor_end(0.0), 0.0);
        assert_eq!(l.offset_limits(), (-116.0, -116.0));
        // The keyboard shortens the viewport as the last row grows past
        // it: the list was at its end, so it follows.
        l.viewport = 609.0;
        assert_eq!(l.measured(1, 442.0), 0.0);
        assert_eq!(l.anchor_end(0.0), 125.0);
        assert_eq!(l.offset, 9.0);
        // The trailing inset is scrolled past too.
        l.inset = (116.0, 34.0);
        assert_eq!(l.end_offset(), 43.0);
        assert_eq!(l.offset_limits(), (-116.0, 43.0));
        // Scrolled up past the threshold, growth below leaves it alone.
        l.anchor_end(0.0);
        l.reported(-116.0, 0);
        l.measured(1, 500.0);
        assert_eq!(l.anchor_end(0.0), 0.0);
    }

    #[test]
    fn inverted_lists_rest_with_their_first_item_above_the_trailing_inset() {
        // A chat: a card floats over the list's top and a composer over its
        // bottom, each with a content inset to keep the rows clear of it.
        let mut l = list(40, 50.0, 800.0);
        l.set_inverted(true);
        l.inset = (120.0, 100.0);
        l.anchor_end(0.0);
        // Item 0 ends where the composer starts, not under it, and the list
        // is at its start.
        let item_0_end = l.to_content(l.item_at(0), 50.0) + 50.0 - l.offset;
        assert_eq!(item_0_end, 700.0);
        assert_eq!(l.offset, l.offset_limits().1);
        // The viewport itself starts under the composer: the rows it shows
        // are the ones between the card and the composer, not the ones
        // above the screen.
        assert_eq!(l.natural_offset(), -100.0);
        assert_eq!(l.viewable_items(), Some((0, 13)));
        // A chat that loads at its start is at its start: a new message
        // shows, until the user scrolls away from item 0.
        l.loads_at_start = true;
        assert!(!l.keeps_visible_rows());
        l.offset -= 2.0 * PIN_SLACK;
        assert!(l.keeps_visible_rows());
        l.offset += 2.0 * PIN_SLACK;
        // Its end (the oldest rows) is at the top, under the card.
        assert_eq!(l.end_offset(), -120.0);
        // The composer grows a line: the list keeps item 0 above it, and
        // back when it shrinks.
        l.inset = (120.0, 140.0);
        assert_eq!(l.anchor_end(0.0), 40.0);
        assert_eq!(l.to_content(l.item_at(0), 50.0) + 50.0 - l.offset, 660.0);
        l.inset = (120.0, 100.0);
        assert_eq!(l.anchor_end(0.0), -40.0);
        assert_eq!(l.to_content(l.item_at(0), 50.0) + 50.0 - l.offset, 700.0);
        // A thread shorter than the screen lies between the insets, where
        // the platforms rest a scroll view too short to scroll.
        let mut l = list(3, 50.0, 800.0);
        l.set_inverted(true);
        l.inset = (120.0, 100.0);
        l.anchor_end(0.0);
        assert_eq!(l.offset_limits(), (-120.0, -120.0));
        assert_eq!(l.offset, -120.0);
        assert_eq!(l.to_content(l.item_at(0), 50.0) + 50.0 - l.offset, 700.0);
        assert_eq!(l.to_content(l.item_at(2), 50.0) - l.offset, 550.0);
        assert_eq!(l.viewable_items(), Some((0, 2)));
        // The composer grows: the rows move up with it, the list still at
        // its start under the card.
        l.inset = (120.0, 140.0);
        assert_eq!(l.anchor_end(0.0), 0.0);
        assert_eq!(l.offset, -120.0);
        assert_eq!(l.to_content(l.item_at(0), 50.0) + 50.0 - l.offset, 660.0);
    }

    #[test]
    fn inverted_lists_scrolled_within_their_trailing_inset_keep_the_visible_rows() {
        // A chat scrolled up less than its composer's inset is away from
        // its start: changes around item 0 keep what shows in place, as
        // they do further up.
        let on_screen = |l: &ListState, i: u32| l.to_content(l.item_at(i), 50.0) - l.offset;
        let mut l = list(100, 50.0, 400.0);
        l.set_inverted(true);
        l.loads_at_start = true;
        l.inset = (0.0, 100.0);
        l.anchor_end(0.0);
        assert_eq!(l.offset, 4700.0);
        l.measured(0, 50.0);
        l.anchor_end(0.0);
        l.reported(4650.0, 0);
        assert_eq!(l.natural_offset(), -50.0);
        // Item 0 grows (a reaction): it grows down, under the composer,
        // the rows above it stay.
        let before = on_screen(&l, 1);
        let scroll = l.measured(0, 60.0);
        l.offset += scroll;
        l.anchor_end(0.0);
        assert_eq!(on_screen(&l, 1), before);
        // A new message arrives before item 0: the rows on screen stay.
        let before = on_screen(&l, 1);
        l.splice(0, 0, 1);
        l.take_splice_anchor();
        l.anchor_end(0.0);
        assert_eq!(on_screen(&l, 2), before);
    }

    #[test]
    fn inverted_lists_load_at_their_start_and_keep_the_visible_rows() {
        let mut l = list(100, 50.0, 400.0);
        l.set_inverted(true);
        l.loads_at_start = true;
        l.anchor_end(0.0);
        let mut binds = Vec::new();
        // Opens at its start (item 0 at the bottom): no event.
        assert!(!l.update_window(&mut binds, None).start);
        // Scrolled up, then back down to 200 px from the start.
        l.reported(5000.0 - 400.0 - 1000.0, 0);
        assert!(!l.update_window(&mut binds, None).start);
        l.reported(5000.0 - 400.0 - 200.0, 0);
        assert!(l.update_window(&mut binds, None).start);
        // Newer items arrive before item 0: the rows on screen stay.
        let on_screen = |l: &ListState, i: u32| l.to_content(l.item_at(i), 50.0) - l.offset;
        let before = on_screen(&l, 4);
        l.splice(0, 0, 4);
        let scrolled = l.take_splice_anchor() + l.anchor_end(0.0);
        assert_eq!(scrolled, 0.0);
        assert_eq!(on_screen(&l, 8), before);
        // So does their measuring.
        let offset = l.offset;
        let anchor = l.measured(0, 80.0);
        l.offset += anchor;
        assert_eq!(anchor + l.anchor_end(anchor), 0.0);
        assert_eq!(l.offset, offset);
        // A forwarded parent correction shares the same inverted integral
        // contract; returning that measured row to its old size cancels too.
        let offset = l.offset;
        let anchor = l.measured(0, 50.0);
        assert_eq!(anchor, 30.0);
        l.anchor_by(anchor);
        assert_eq!(anchor + l.anchor_end(0.0), 0.0);
        assert_eq!(l.offset, offset);
        assert_eq!(on_screen(&l, 8), before);
        // At the start, what arrives there shows (a chat's new message).
        let mut c = list(100, 50.0, 400.0);
        c.set_inverted(true);
        c.loads_at_start = true;
        c.anchor_end(0.0);
        c.splice(0, 0, 1);
        c.take_splice_anchor();
        c.anchor_end(0.0);
        assert_eq!(c.natural_offset(), 0.0);
        // Without `onLoadMoreAtStart`, an inverted list keeps its distance
        // from the end wherever it is, as it always did.
        let mut d = list(100, 50.0, 400.0);
        d.set_inverted(true);
        d.anchor_end(0.0);
        d.reported(5000.0 - 400.0 - 200.0, 0);
        d.splice(0, 0, 4);
        assert_eq!(d.take_splice_anchor(), 0.0);
        d.anchor_end(0.0);
        assert_eq!(d.natural_offset(), 200.0);
    }

    #[test]
    fn shrinking_count_unbinds() {
        let mut l = list(100, 50.0, 400.0);
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        l.set_count(3);
        binds.clear();
        l.update_window(&mut binds, None);
        assert_eq!(l.slots.iter().filter(|s| s.index.is_some()).count(), 3);
    }

    #[test]
    fn a_terminal_s_columns_are_whole_equal_cells() {
        // 9 columns in 1360pt (170 Cells) padded a Cell each side, 2 Cells
        // apart: 16.9 Cells each, rounded down. Each rounded on its own,
        // the last would end in the padding.
        let mut l = list(90, 50.0, 1000.0);
        l.set_columns(9);
        l.content.padding.left = crate::Points(8.0);
        l.content.padding.right = crate::Points(8.0);
        l.content.column_gap = crate::Points(16.0);
        assert_eq!(l.column(1360.0, 1, Some(8.0)), (8.0 + 128.0 + 16.0, 128.0));
        let (x, width) = l.column(1360.0, 8, Some(8.0));
        assert!(x + width <= 1360.0 - 8.0, "the last inside the padding");
    }

    #[test]
    fn columns_share_rows() {
        let mut l = list(10, 50.0, 1000.0);
        l.set_columns(3);
        // 4 rows of 50.
        assert_eq!(l.blocks().total, 200.0);
        assert_eq!(l.item_at(4), 50.0);
        assert_eq!(l.column_of(4), 1);
        // A row is as tall as its tallest item.
        l.measured(4, 80.0);
        assert_eq!(l.item_at(6), 130.0);
        assert_eq!(l.column(320.0, 2, None), (320.0 * 2.0 / 3.0, 320.0 / 3.0));
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        assert_eq!(binds.len(), 10);
    }

    #[test]
    fn cells_align_on_the_cross_axis() {
        for horizontal in [false, true] {
            let mut l = list(2, 50.0, 200.0);
            l.set_horizontal(horizontal);
            let (start, cross) = l.column(200.0, 0, None);
            assert_eq!(l.align_cross(start, cross, 40.0), 0.0, "{horizontal}");
            for (align, expected) in [
                (taffy::AlignItems::STRETCH, 0.0),
                (taffy::AlignItems::FLEX_START, 0.0),
                (taffy::AlignItems::CENTER, 80.0),
                (taffy::AlignItems::FLEX_END, 160.0),
            ] {
                assert!(l.set_content(ListContentStyle {
                    align_items: Some(align),
                    ..ListContentStyle::default()
                }));
                assert_eq!(
                    l.align_cross(start, cross, 40.0),
                    expected,
                    "{horizontal}: {align:?}"
                );
            }
        }
    }

    #[test]
    fn a_mirrored_horizontal_list_keeps_its_left_padding_on_the_left() {
        // Laid out left to right and shown mirrored: the left padding is the
        // end of its main axis, so it shows on the left.
        let mut l = list(3, 50.0, 1000.0);
        l.set_horizontal(true);
        l.set_content(ListContentStyle {
            padding: EdgeInsets {
                left: px(16.0),
                ..EdgeInsets::default()
            },
            ..ListContentStyle::default()
        });
        assert_eq!(l.blocks().body, 16.0);
        l.set_mirrored(true);
        assert_eq!(l.blocks().body, 0.0);
        assert_eq!(l.blocks().total, 3.0 * 50.0 + 16.0);
    }

    #[test]
    fn padding_gaps_and_extras() {
        let mut l = list(3, 50.0, 1000.0);
        l.set_content(ListContentStyle {
            padding: EdgeInsets {
                top: px(10.0),
                right: px(16.0),
                bottom: px(20.0),
                left: px(16.0),
            },
            row_gap: px(8.0),
            column_gap: px(0.0),
            ..ListContentStyle::default()
        });
        l.add_slot_cell(CellSlot::Header, 7);
        l.measured_extra(ExtraKind::Header, 30.0);
        l.add_slot_cell(CellSlot::Footer, 8);
        l.measured_extra(ExtraKind::Footer, 40.0);
        let b = l.blocks();
        assert_eq!(b.header, 10.0);
        assert_eq!(b.body, 10.0 + 30.0 + 8.0);
        // Three items with two gaps between them.
        assert_eq!(b.footer, b.body + 3.0 * 50.0 + 2.0 * 8.0 + 8.0);
        assert_eq!(b.total, b.footer + 40.0 + 20.0);
        assert_eq!(l.full_width(400.0), (16.0, 368.0));
        // No items: the empty placeholder takes their place.
        l.set_count(0);
        l.add_slot_cell(CellSlot::Empty, 9);
        l.measured_extra(ExtraKind::Empty, 100.0);
        let b = l.blocks();
        assert_eq!(b.footer, b.body + 100.0 + 8.0);
    }

    #[test]
    fn the_scroll_position_is_the_row_at_the_viewports_start_and_the_depth_into_it() {
        assert_eq!(list(0, 50.0, 400.0).scroll_position(), None);
        // A header, then rows 50 points apart with 8-point gaps.
        let mut l = list(100, 50.0, 400.0);
        l.set_content(ListContentStyle {
            row_gap: px(8.0),
            ..ListContentStyle::default()
        });
        l.add_slot_cell(CellSlot::Header, 7);
        l.measured_extra(ExtraKind::Header, 30.0);
        assert_eq!(l.scroll_position(), Some((0, -38.0)));
        l.measured(1, 90.0);
        // In row 2, 5 points in.
        l.offset = 38.0 + 58.0 + 98.0 + 5.0;
        assert_eq!(l.scroll_position(), Some((2, 5.0)));
        // In the gap after row 2: past its size.
        l.offset = 38.0 + 58.0 + 98.0 + 52.0;
        assert_eq!(l.scroll_position(), Some((2, 52.0)));
        // Rows of three: the row's first item.
        l.set_columns(3);
        l.offset = 38.0 + 58.0 + 10.0;
        assert_eq!(l.scroll_position(), Some((3, 10.0)));
        // An inverted list counts from item 0 at the bottom.
        let mut l = list(100, 50.0, 400.0);
        l.set_inverted(true);
        l.anchor_end(0.0);
        assert_eq!(l.scroll_position(), Some((0, 0.0)));
        l.offset -= 120.0;
        assert_eq!(l.scroll_position(), Some((2, 20.0)));
    }

    #[test]
    fn lists_follow_the_end_within_the_threshold() {
        let mut l = list(100, 50.0, 400.0);
        l.set_follow_end(Some(10.0), false);
        assert_eq!(l.anchor_end(0.0), 0.0, "starts where it is");
        // At the end: the last item grows by 30, the list follows.
        l.offset = 5000.0 - 400.0;
        l.measured(99, 80.0);
        assert_eq!(l.anchor_end(0.0), 30.0);
        assert_eq!(l.offset, 5030.0 - 400.0);
        // Scrolled up: it grows below what is visible, which stays.
        l.offset = 1000.0;
        l.measured(99, 120.0);
        assert_eq!(l.anchor_end(0.0), 0.0);
        assert_eq!(l.offset, 1000.0);
        // A child list first corrects overestimated rows above the reader;
        // its remaining rows then make the containing row taller overall.
        let mut child = list(20, 50.0, 400.0);
        child.set_follow_end(Some(10.0), false);
        child.anchor_end(0.0);
        child.reported(600.0, 0);
        child.anchor_by(-100.0);
        child.measured(19, 250.0);
        assert_eq!(child.anchor_end(0.0), 300.0);
        assert_eq!(child.offset, 800.0);

        // An insertion before a reader well away from the end keeps its
        // source in view; the correction itself is no reason to follow end.
        let mut prepended = list(20, 50.0, 400.0);
        prepended.set_follow_end(Some(10.0), false);
        prepended.anchor_end(0.0);
        prepended.reported(100.0, 0);
        prepended.splice(0, 0, 12);
        assert_eq!(prepended.offset, 700.0);
        assert_eq!(prepended.take_splice_anchor(), 600.0);
        assert_eq!(prepended.anchor_end(0.0), 0.0);
        assert_eq!(prepended.offset, 700.0);

        // Without the option, nothing follows.
        let mut m = list(100, 50.0, 400.0);
        m.anchor_end(0.0);
        m.offset = 5000.0 - 400.0;
        m.measured(99, 80.0);
        assert_eq!(m.anchor_end(0.0), 0.0);

        // Re-enabling at the end follows an append in the same layout turn,
        // while scrolled up it keeps what is visible.
        m.offset = 5030.0 - 400.0;
        m.splice(100, 0, 1);
        m.set_follow_end(Some(10.0), false);
        assert_eq!(m.anchor_end(0.0), 50.0);
        assert_eq!(m.offset, 5080.0 - 400.0);

        m.set_follow_end(None, false);
        m.offset = 1000.0;
        m.anchor_end(0.0);
        m.splice(101, 0, 1);
        m.set_follow_end(Some(10.0), false);
        assert_eq!(m.anchor_end(0.0), 0.0);
    }

    /// A `follow_end` list of 100 rows of 50 pt in a 400 pt viewport,
    /// scrolled to its end (threshold 80).
    fn followed_list() -> ListState {
        let mut l = list(100, 50.0, 400.0);
        l.set_follow_end(Some(80.0), false);
        l.anchor_end(0.0);
        l.offset = l.own_end();
        l
    }

    /// The last row grows by `by`: `end` moves away by that much.
    fn last_row_grows(l: &mut ListState, by: f32) {
        let size = l.sizes.items.get(&99).copied().unwrap_or(50.0) + by;
        l.measured(99, size);
    }

    #[test]
    fn a_held_drag_owns_the_scroll_until_the_gesture_rests() {
        let mut l = followed_list();
        l.scroll_lifecycle(EventKind::ScrollDragStart);
        // Rows stream in under the held finger: the list stays put, and
        // the unfollowed growth still counts.
        last_row_grows(&mut l, 30.0);
        assert_eq!(l.anchor_end(0.0), 0.0);
        assert_eq!(l.offset, 4600.0);
        // Let go: settling is not idle — a release must not reopen the
        // follow before momentum and bounce settle.
        l.scroll_lifecycle(EventKind::ScrollDragEnd);
        last_row_grows(&mut l, 30.0);
        assert_eq!(l.anchor_end(0.0), 0.0);
        // Rest within the threshold: the next growth is followed again.
        l.scroll_lifecycle(EventKind::ScrollEnd);
        last_row_grows(&mut l, 30.0);
        assert_eq!(l.anchor_end(0.0), 90.0);
        assert_eq!(l.offset, 4690.0);
    }

    #[test]
    fn growth_past_the_threshold_during_a_hold_stays_unfollowed() {
        let mut l = followed_list();
        l.scroll_lifecycle(EventKind::ScrollDragStart);
        // 120 pt of growth under the held finger: past the 80 pt
        // threshold, so rest does not resume the follow.
        last_row_grows(&mut l, 120.0);
        assert_eq!(l.anchor_end(0.0), 0.0);
        l.scroll_lifecycle(EventKind::ScrollDragEnd);
        l.scroll_lifecycle(EventKind::MomentumStart);
        l.scroll_lifecycle(EventKind::ScrollEnd);
        last_row_grows(&mut l, 30.0);
        assert_eq!(l.anchor_end(0.0), 0.0);
        assert_eq!(l.offset, 4600.0);
    }

    #[test]
    fn a_late_scroll_end_does_not_release_a_new_drag() {
        let mut l = followed_list();
        l.scroll_lifecycle(EventKind::ScrollDragStart);
        l.scroll_lifecycle(EventKind::ScrollDragEnd);
        l.scroll_lifecycle(EventKind::MomentumStart);
        // A new drag catches the glide; the old one's rest is not its end.
        l.scroll_lifecycle(EventKind::ScrollDragStart);
        l.scroll_lifecycle(EventKind::ScrollEnd);
        assert_eq!(l.ownership, ScrollOwnership::Dragging);
        last_row_grows(&mut l, 30.0);
        assert_eq!(l.anchor_end(0.0), 0.0);
    }

    #[test]
    fn a_quiet_settling_heals_while_motion_and_a_held_drag_keep_the_hold() {
        use std::time::Duration;
        let clock = crate::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let _clock = clock.enter();
        let mut l = followed_list();
        // A held finger never times out.
        l.scroll_lifecycle(EventKind::ScrollDragStart);
        clock.advance_to(crate::time::now() + Duration::from_secs(10));
        last_row_grows(&mut l, 30.0);
        assert_eq!(l.anchor_end(0.0), 0.0);
        // Released: each offset the glide reports refreshes the quiet
        // window, so a long fling stays owned until it rests.
        l.scroll_lifecycle(EventKind::ScrollDragEnd);
        clock.advance_to(crate::time::now() + Duration::from_millis(400));
        l.moved_to(l.offset - 10.0, true);
        clock.advance_to(crate::time::now() + Duration::from_millis(400));
        last_row_grows(&mut l, 30.0);
        assert_eq!(l.anchor_end(0.0), 0.0, "400 ms after the last move");
        clock.advance_to(crate::time::now() + Duration::from_millis(200));
        last_row_grows(&mut l, 30.0);
        assert_eq!(
            l.anchor_end(0.0),
            100.0,
            "600 ms quiet: healed, and within the threshold"
        );
    }

    #[test]
    fn a_drag_never_pulls_native_overscroll_back() {
        let mut l = followed_list();
        l.scroll_lifecycle(EventKind::ScrollDragStart);
        // The gesture rubber-bands 20 pt past the end.
        l.offset = l.own_end() + 20.0;
        // Content that shrinks or grows a little: no competing scroll.
        l.measured(99, 40.0);
        assert_eq!(l.anchor_end(0.0), 0.0);
        l.measured(99, 60.0);
        assert_eq!(l.anchor_end(0.0), 0.0);
        // Released, still gliding on the platform's bounce: no yank
        // either, even from growth past the whole overscroll.
        l.scroll_lifecycle(EventKind::ScrollDragEnd);
        l.measured(99, 160.0);
        assert_eq!(l.anchor_end(0.0), 0.0);
        assert_eq!(l.offset, 4620.0);
        // The platform's bounce settled the overscroll and reported
        // rest: following resumes.
        l.moved_to(l.own_end(), true);
        l.scroll_lifecycle(EventKind::ScrollEnd);
        l.measured(99, 190.0);
        assert_eq!(l.anchor_end(0.0), 30.0);
    }

    #[test]
    fn an_idle_list_follows_growth_a_shrink_left_unreported() {
        let mut l = followed_list();
        // The last row shrinks by 20 pt and the platform's clamp of the
        // offset past the new end has not reported yet.
        l.measured(99, 30.0);
        assert_eq!(l.anchor_end(0.0), 0.0);
        // A new row arrives at its estimate: the offset sits past `was`,
        // and the list still follows the end back (not lagging a row).
        l.set_count(101);
        l.measured(100, 50.0);
        assert_eq!(l.anchor_end(0.0), 30.0);
        assert_eq!(l.offset, l.own_end());
    }

    #[test]
    fn an_idle_bottom_aligned_list_still_follows_a_shrinking_end() {
        let mut l = list(100, 50.0, 400.0);
        l.set_alignment(ListAlignment::Bottom);
        for i in 0..100 {
            l.measured(i, 50.0);
        }
        l.anchor_end(0.0);
        assert_eq!(l.offset, 4600.0);
        // The last rows go away or shrink: the list stays at the end.
        l.set_count(98);
        l.measured(97, 30.0);
        assert_eq!(l.anchor_end(0.0), -120.0);
        assert_eq!(l.offset, 4480.0);
    }

    #[test]
    fn scroll_commands_take_the_scroll_back_from_the_gesture() {
        let mut l = followed_list();
        // scrollToEnd breaks even a drag: the app's jump to the bottom.
        l.scroll_lifecycle(EventKind::ScrollDragStart);
        l.command_scrolled(true);
        assert_eq!(l.ownership, ScrollOwnership::Idle);
        // scrollTo / scrollToIndex end a settling release, not a drag.
        l.scroll_lifecycle(EventKind::ScrollDragStart);
        l.command_scrolled(false);
        assert_eq!(l.ownership, ScrollOwnership::Dragging);
        l.scroll_lifecycle(EventKind::ScrollDragEnd);
        l.command_scrolled(false);
        assert_eq!(l.ownership, ScrollOwnership::Idle);
    }

    #[test]
    fn lists_that_watch_the_scroll_lifecycle() {
        // Only a list that follows its end in a scroll view of its own.
        let mut l = list(100, 50.0, 400.0);
        assert!(!l.watches_scroll_ownership());
        l.set_follow_end(Some(80.0), false);
        assert!(l.watches_scroll_ownership());
        l.set_follow_end(None, false);
        assert!(!l.watches_scroll_ownership());
        l.set_alignment(ListAlignment::Bottom);
        assert!(l.watches_scroll_ownership());
        l.set_inverted(true);
        assert!(!l.watches_scroll_ownership());
        let mut p = list(100, 50.0, 400.0);
        p.set_follow_end(Some(80.0), false);
        p.set_parent(true);
        assert!(!p.watches_scroll_ownership());
        assert_eq!(p.ownership, ScrollOwnership::Idle);
    }

    #[test]
    fn a_watch_turned_off_mid_drag_forgets_the_gesture() {
        // `follow_end` going Some → None under a finger drops the list's
        // DragEnd / ScrollEnd: turning back on must not find a stale
        // `Dragging`.
        let mut l = followed_list();
        l.scroll_lifecycle(EventKind::ScrollDragStart);
        assert_eq!(l.ownership, ScrollOwnership::Dragging);
        l.set_follow_end(None, false);
        assert_eq!(l.ownership, ScrollOwnership::Idle);
        l.set_follow_end(Some(80.0), false);
        l.measured(99, 90.0);
        assert_eq!(l.anchor_end(0.0), 40.0, "follows again at once");
        l.measured(99, 130.0);
        assert_eq!(l.anchor_end(0.0), 40.0, "keeps following subsequent growth");
        // Same for `alignment` Bottom → Top and `inverted` turning on.
        let mut b = list(100, 50.0, 400.0);
        b.set_alignment(ListAlignment::Bottom);
        b.scroll_lifecycle(EventKind::ScrollDragStart);
        b.set_alignment(ListAlignment::Top);
        assert_eq!(b.ownership, ScrollOwnership::Idle);
        let mut i = followed_list();
        i.scroll_lifecycle(EventKind::ScrollDragStart);
        i.set_inverted(true);
        assert_eq!(i.ownership, ScrollOwnership::Idle);
    }

    #[test]
    fn inverted_lists_start_at_the_end_and_keep_their_distance_from_it() {
        let mut l = list(100, 50.0, 400.0);
        l.set_inverted(true);
        // Starts scrolled to the end; item 0 is at the bottom.
        assert_eq!(l.anchor_end(0.0), 5000.0 - 400.0);
        assert_eq!(l.to_content(l.item_at(0), 50.0), 4950.0);
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        assert_eq!(binds.first().map(|b| b.1), Some(0));
        // The overscan past the end goes the other way: items 0..=24.
        assert!(binds.iter().all(|b| b.1 <= 24));
        // Older items load (appended): the visible content stays put.
        l.set_count(120);
        assert_eq!(l.anchor_end(0.0), 1000.0);
        assert_eq!(l.offset, 5600.0);
        assert_eq!(l.to_content(l.item_at(0), 50.0), 5950.0);
        // A short list sits at the bottom.
        let mut s = list(2, 50.0, 400.0);
        s.set_inverted(true);
        s.anchor_end(0.0);
        assert_eq!(s.offset, 0.0);
        assert_eq!(s.to_content(s.item_at(0), 50.0), 350.0);
    }

    #[test]
    fn sticky_items_stick_at_their_offset() {
        let mut l = list(100, 50.0, 400.0);
        l.set_sticky(vec![0, 30]);
        l.set_sticky_offset(20.0);
        // Ranges are scroll offsets: item 0 is pinned 20 from the top from
        // the start (pushed down by 20), item 30 from 1480 on; 30 pushes 0
        // out when it reaches 0's end, 50 below the offset.
        assert_eq!(
            l.sticky_range(0, 1, 50.0),
            StickyRange {
                cell: 1,
                start: -20.0,
                end: 1430.0,
                offset: None,
                pinned: false,
            }
        );
        assert_eq!(l.sticky_range(30, 2, 50.0).start, 1480.0);
        // The pinned item is the last one that reached the offset.
        l.offset = 1470.0;
        assert_eq!(l.active_sticky(), Some(0));
        l.offset = 1480.0;
        assert_eq!(l.active_sticky(), Some(30));
        // Without it again: as before.
        l.set_sticky_offset(0.0);
        assert_eq!(l.sticky_range(0, 1, 50.0).start, 0.0);
        assert_eq!(l.active_sticky(), Some(0));
        // A negative offset sticks items partly out of view.
        l.set_sticky_offset(-10.0);
        assert_eq!(l.sticky_range(30, 2, 50.0).start, 1510.0);
    }

    #[test]
    fn sticky_items_stay_rendered_and_travel_until_the_next() {
        let mut l = list(100, 50.0, 400.0);
        l.set_sticky(vec![30, 0]);
        l.offset = 1000.0;
        assert_eq!(l.active_sticky(), Some(0));
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        assert!(binds.iter().any(|b| b.1 == 0), "{binds:?}");
        assert_eq!(
            l.sticky_range(0, 1, 50.0),
            StickyRange {
                cell: 1,
                start: 0.0,
                end: 1450.0,
                offset: None,
                pinned: false,
            }
        );
        assert_eq!(l.sticky_range(30, 1, 50.0).end, f32::INFINITY);
        l.offset = 1600.0;
        assert_eq!(l.active_sticky(), Some(30));
    }

    #[test]
    fn the_sticky_item_before_the_pinned_one_stays_rendered() {
        let mut l = list(100, 50.0, 400.0);
        l.set_sticky(vec![0, 30, 60]);
        // 60 is pinned; 30 starts at 1500, far above the rendered window.
        l.offset = 3200.0;
        assert_eq!(l.active_sticky(), Some(60));
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        let bound = |l: &ListState, i: u32| l.slots.iter().any(|s| s.index == Some(i));
        assert!(bound(&l, 60) && bound(&l, 30), "{binds:?}");
        assert!(!bound(&l, 0));
        // Scrolled back into 30's rows: 30 is pinned and 0 waits above it.
        l.offset = 2000.0;
        binds.clear();
        l.update_window(&mut binds, None);
        assert!(bound(&l, 30) && bound(&l, 0), "{binds:?}");
        assert!(!bound(&l, 60));
    }

    #[test]
    fn prefetch_reports_the_rows_ahead_in_the_direction_of_travel_once() {
        let window = |l: &ListState| {
            let (start, end) = l.item_window(l.natural_offset());
            l.items_in(start, end).unwrap()
        };
        let reported = |l: &mut ListState| l.prefetch().into_iter().flatten().collect::<Vec<_>>();
        let mut l = list(200, 50.0, 400.0);
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        // At rest where it opens: the rows past the window, towards the end.
        let (_, last) = window(&l);
        assert_eq!(reported(&mut l), [(last + 1, last + 6)]);
        // Idle: nothing more.
        assert_eq!(reported(&mut l), []);
        // Scrolled down: only the rows that came into the lookahead.
        l.reported(500.0, 0);
        l.update_window(&mut binds, None);
        let (_, next) = window(&l);
        assert!(next > last);
        assert_eq!(reported(&mut l), [(last + 7, next + 6)]);
        // Far down, then back up: the rows before the window.
        l.reported(3000.0, 0);
        l.update_window(&mut binds, None);
        reported(&mut l);
        l.reported(2800.0, 0);
        l.update_window(&mut binds, None);
        let (first, _) = window(&l);
        assert_eq!(reported(&mut l), [(first - 6, first - 1)]);
        // A change of the items starts over.
        l.set_count(150);
        l.update_window(&mut binds, None);
        let (first, _) = window(&l);
        assert_eq!(reported(&mut l), [(first - 6, first - 1)]);
        // Rows replaced at the start: the lookahead is reported again, from the
        // window after the update, still in the direction of travel (back).
        l.splice(0, 5, 5);
        l.update_window(&mut binds, None);
        let (first, _) = window(&l);
        assert_eq!(reported(&mut l), [(first - 6, first - 1)]);
        // Rows appended at the end: nothing; the lookahead holds.
        l.splice(l.count, 0, 10);
        l.update_window(&mut binds, None);
        assert_eq!(reported(&mut l), []);
        // In whole rows of columns.
        let mut l = list(200, 50.0, 400.0);
        l.set_columns(3);
        l.update_window(&mut binds, None);
        let (_, last) = window(&l);
        assert_eq!(reported(&mut l), [(last + 1, last + 18)]);
    }

    #[test]
    fn viewability_thresholds() {
        let mut l = list(100, 100.0, 400.0);
        l.offset = 50.0;
        // Any visible pixel: items 0..=4.
        assert_eq!(l.viewable_items(), Some((0, 4)));
        l.viewability.item_visible_threshold = Some(Percentage(0.6));
        assert_eq!(l.viewable_items(), Some((1, 3)));
        l.viewability.item_visible_threshold = Some(Percentage(0.5));
        assert_eq!(l.viewable_items(), Some((0, 4)));
    }

    #[test]
    fn viewability_excludes_covered_edges_without_moving_the_list() {
        let mut l = list(10, 100.0, 400.0);
        l.offset = 50.0;
        l.viewability.viewport_inset.top = px(50.0);
        assert_eq!(l.viewable_items(), Some((1, 4)));
        l.viewability.viewport_inset.bottom = px(150.0);
        assert_eq!(l.viewable_items(), Some((1, 2)));
        l.viewability.viewport_inset.bottom = px(149.5);
        assert_eq!(l.viewable_items(), Some((1, 3)));
        l.viewability.viewport_inset.top = px(250.5);
        assert_eq!(l.viewable_items(), None);
        l.viewability.viewport_inset.bottom = px(200.0);
        assert_eq!(l.viewable_items(), None);
        l.viewability.viewport_inset = EdgeInsets::default();
        assert_eq!(l.viewable_items(), Some((0, 4)));
    }

    #[test]
    fn viewability_uses_the_uncovered_viewport_for_coverage_only() {
        let mut l = list(10, 100.0, 400.0);
        l.viewability.viewport_inset.top = px(75.0);
        l.viewability.viewport_inset.bottom = px(275.0);
        l.viewability.view_area_coverage_threshold = Some(Percentage(0.5));
        assert_eq!(l.viewable_items(), Some((0, 1)));
        l.viewability.view_area_coverage_threshold = None;
        l.viewability.item_visible_threshold = Some(Percentage(0.5));
        assert_eq!(l.viewable_items(), None);
    }

    #[test]
    fn viewability_insets_follow_physical_edges_when_reversed() {
        let mut l = list(10, 100.0, 400.0);
        l.set_inverted(true);
        l.offset = 600.0;
        l.viewability.viewport_inset.top = px(100.0);
        l.viewability.viewport_inset.bottom = px(200.0);
        assert_eq!(l.viewable_items(), Some((2, 2)));
        l.set_inverted(false);
        l.set_horizontal(true);
        l.set_mirrored(true);
        l.offset = 0.0;
        l.viewability.viewport_inset.right = px(200.0);
        assert_eq!(l.viewable_items(), Some((2, 3)));
    }

    #[test]
    fn viewability_fraction_boundaries_and_viewport_precedence() {
        let mut l = list(100, 100.0, 400.0);
        l.offset = 50.0;
        l.viewability.item_visible_threshold = Some(Percentage(1.0));
        assert_eq!(l.viewable_items(), Some((1, 3)));
        l.viewability.view_area_coverage_threshold = Some(Percentage(0.125));
        assert_eq!(l.viewable_items(), Some((0, 4)));
        l.viewability.view_area_coverage_threshold = Some(Percentage(0.126));
        assert_eq!(l.viewable_items(), Some((1, 3)));
        l.viewability.view_area_coverage_threshold = Some(Percentage(0.0));
        l.offset = 100.0;
        assert_eq!(l.viewable_items(), Some((1, 4)));
    }

    #[test]
    fn a_bottom_aligned_list_follows_its_end_through_rounded_offsets() {
        // A terminal's rows at a fractional height, the browser reporting
        // whole pixels: each report a little short of where the core put
        // the list must not read as the user scrolling up.
        let mut l = list(100, 18.0, 677.714);
        l.set_alignment(ListAlignment::Bottom);
        for i in 0..100 {
            l.measured(i, 18.0);
        }
        l.anchor_end(0.0);
        for step in 0..30 {
            let at = l.count;
            l.splice(at, 0, 3);
            l.take_splice_anchor();
            l.anchor_end(0.0);
            for i in at..l.count {
                l.measured(i, 18.381);
            }
            let scroll = l.anchor_end(0.0);
            assert!(scroll > 0.0, "step {step} follows the end");
            assert_eq!(l.offset, l.content_len() - l.viewport);
            // Rounded twice over (where the scroll started and where it
            // landed): a pixel and a half short.
            l.reported(l.offset - 1.4, 0);
        }
    }

    #[test]
    fn stale_offset_reports_keep_pending_scrolls() {
        let mut l = list(100, 50.0, 400.0);
        l.offset = 500.0;
        l.issue_scroll_by(30.0);
        // Reported before the platform applied the shift.
        l.reported(500.0, 0);
        assert_eq!(l.offset, 530.0);
        l.issue_scroll_to(1000.0, false);
        l.reported(531.0, 1);
        assert_eq!(l.offset, 1000.0);
        l.reported(1003.0, 2);
        assert_eq!(l.offset, 1003.0);
        assert!(l.pending.is_empty());
        // Repeated instant ScrollTo commands supersede earlier pending entries
        // so platforms that omit no-op scroll events cannot grow pending forever.
        for _ in 0..10 {
            l.issue_scroll_to(1002.0, false);
        }
        assert_eq!(l.pending.len(), 1);
    }

    #[test]
    fn extras_at_the_top_do_not_scroll_the_list() {
        let mut l = list(0, 50.0, 400.0);
        l.add_slot_cell(CellSlot::Empty, 3);
        assert_eq!(l.measured_extra(ExtraKind::Empty, 65.0), 0.0);
        let mut l = list(100, 50.0, 400.0);
        l.add_slot_cell(CellSlot::Header, 3);
        assert_eq!(l.measured_extra(ExtraKind::Header, 30.0), 0.0);
        // Scrolled past it: the visible content keeps its place.
        l.offset = 500.0;
        assert_eq!(l.measured_extra(ExtraKind::Header, 40.0), 10.0);
        // Inverted lists anchor to their end instead.
        l.set_inverted(true);
        assert_eq!(l.measured_extra(ExtraKind::Header, 50.0), 0.0);
    }

    #[test]
    fn splices_keep_measurements_cells_and_the_visible_content() {
        let mut l = list(100, 50.0, 400.0);
        let mut binds = Vec::new();
        l.offset = 1000.0;
        l.update_window(&mut binds, None);
        for (slot, index) in binds.drain(..) {
            l.add_slot_cell(CellSlot::Item(slot), 100 + slot);
            l.rendered(100 + slot, index);
        }
        l.measured(25, 80.0);
        // Three items arrive at the top: item 20 (the first visible) keeps
        // its place on screen.
        let before = l.item_at(20) - l.offset;
        l.splice(0, 0, 3);
        assert_eq!(l.count, 103);
        assert_eq!(l.item_at(23) - l.offset, before);
        assert_eq!(l.take_splice_anchor(), 150.0);
        // Item 25's measurement moved with it.
        assert_eq!(l.row_extent(28), 80.0);
        // Cells follow their items, and the runtime is told.
        l.update_window(&mut binds, None);
        assert!(binds.iter().any(|&(_, i)| i == 28));
        assert!(l.slots.iter().any(|s| s.ready() == Some(28)));
        // A change below the viewport moves nothing.
        let offset = l.offset;
        l.splice(90, 2, 0);
        assert_eq!(l.offset, offset);
        assert_eq!(l.count, 101);
    }

    #[test]
    fn batched_splices_bind_only_the_final_source_indices() {
        let mut l = list(2, 50.0, 400.0);
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        assert_eq!(binds, [(0, 0), (1, 1)]);
        binds.clear();
        // Both mutations are published together: the runtime sees only
        // the final one-row snapshot, never the intermediate three rows.
        l.splice(0, 0, 1);
        l.splice(0, 3, 1);
        l.update_window(&mut binds, None);
        assert_eq!(binds, [(1, 0)]);

        // A surviving moved cell still needs its final index, not each
        // intermediate index from consecutive prepends.
        binds.clear();
        l.splice(0, 0, 1);
        l.splice(0, 0, 1);
        l.update_window(&mut binds, None);
        assert_eq!(
            binds
                .iter()
                .filter(|&&(slot, _)| slot == 1)
                .copied()
                .collect::<Vec<_>>(),
            [(1, 2)]
        );
        assert!(
            binds
                .iter()
                .all(|&(slot, index)| l.slots[slot as usize].index == Some(index))
        );
    }

    #[test]
    fn paced_batched_splices_discard_bindings_for_replaced_sources() {
        let mut l = list(100, 50.0, 400.0);
        l.paced = true;
        // Loading history at the start keeps the visible rows anchored,
        // unlike an ordinary list whose newly prepended row must show.
        l.loads_at_start = true;
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        assert_eq!(binds.len(), 8);
        assert!(l.has_paced());
        binds.clear();

        // Both changes publish together. Previously requested cells and
        // overscan cells still waiting must read only the final snapshot.
        l.splice(0, 0, 1);
        l.splice(0, 101, 2);
        l.update_window(&mut binds, None);
        // The prepend moved the viewport to 50: final row 1 is visible,
        // while row 0 is overscan above it and must wait for paced work.
        assert_eq!(binds.iter().map(|b| b.1).collect::<Vec<_>>(), [1]);
        assert_eq!(l.take_paced(100, &mut binds), 1);
        assert_eq!(binds.iter().map(|b| b.1).collect::<Vec<_>>(), [1, 0]);
        assert!(
            binds
                .iter()
                .all(|&(slot, index)| l.slots[slot as usize].requested == Some(index))
        );
        assert!(!l.has_paced());
        binds.clear();

        // An empty final source must not receive even a moved-cell bind.
        l.splice(0, 0, 2);
        l.splice(0, 4, 0);
        l.update_window(&mut binds, None);
        l.take_paced(100, &mut binds);
        assert!(binds.is_empty());
        assert!(!l.has_paced());
    }

    /// A list of `count` rows at `offset` with every cell of its window
    /// made (cell `100 + slot`) and showing its row.
    fn with_cells(count: u32, offset: f32) -> ListState {
        let mut l = list(count, 50.0, 400.0);
        l.offset = offset;
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        for (slot, index) in binds {
            l.add_slot_cell(CellSlot::Item(slot), 100 + slot);
            l.rendered(100 + slot, index);
        }
        l
    }

    /// Each cell and the row it shows.
    fn shown(l: &ListState) -> Vec<(u32, u32)> {
        let mut shown: Vec<_> = l
            .slots
            .iter()
            .filter_map(|s| Some((s.cell, s.ready()?)))
            .collect();
        shown.sort_unstable();
        shown
    }

    /// Rows `0..count` with row `from` moved to `to`.
    fn moved_row(count: u32, from: usize, to: usize) -> (Vec<u32>, Vec<u32>) {
        let old: Vec<u32> = (0..count).collect();
        let mut new = old.clone();
        let row = new.remove(from);
        new.insert(to, row);
        (old, new)
    }

    #[test]
    fn a_moved_row_and_the_rows_it_passed_keep_their_cells() {
        let mut l = with_cells(100, 0.0);
        l.measured(3, 80.0);
        let before = shown(&l);
        let slots = l.slots.len();
        let (old, new) = moved_row(100, 10, 2);
        let diff = ListDiff::new(&old, &new).unwrap();
        l.reorder(&diff);
        // Every cell shows the row it showed, at the row's new index.
        let follow = |(cell, i): (u32, u32)| (cell, diff.new_index(i).unwrap().0);
        assert_eq!(
            shown(&l),
            before.into_iter().map(follow).collect::<Vec<_>>()
        );
        // Measurements went with their rows.
        assert_eq!(l.row_extent(4), 80.0);
        assert_eq!(l.row_extent(3), 50.0);
        // The runtime only learns the new indices: no cell is made or bound
        // to another row.
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        assert_eq!(l.slots.len(), slots);
        for &(slot, index) in &binds {
            assert_eq!(l.slots[slot as usize].rendered, Some(index), "{binds:?}");
        }
        let mut moved: Vec<u32> = binds.iter().map(|b| b.1).collect();
        moved.sort_unstable();
        assert_eq!(moved, (2..=10).collect::<Vec<_>>());
        // At its start the list stays there: the row shows at the top.
        assert_eq!((l.offset, l.take_splice_anchor()), (0.0, 0.0));
    }

    #[test]
    fn moves_inserts_and_removes_keep_the_rows_that_stay() {
        let mut l = with_cells(100, 0.0);
        let before = shown(&l);
        // Row 5 goes, row 1000 arrives at the top, row 12 moves to 3.
        let old: Vec<u32> = (0..100).collect();
        let mut new: Vec<u32> = old.iter().copied().filter(|&k| k != 5 && k != 12).collect();
        new.insert(0, 1000);
        new.insert(3, 12);
        let diff = ListDiff::new(&old, &new).unwrap();
        l.reorder(&diff);
        assert_eq!(l.count, 100);
        let kept: Vec<_> = before
            .iter()
            .filter_map(|&(cell, i)| Some((cell, diff.new_index(i)?.0)))
            .collect();
        assert_eq!(shown(&l), kept);
        // The gone row's cell is free; the new row takes a cell.
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        let new_row = binds.iter().find(|b| b.1 == 0).expect("the new row binds");
        assert_eq!(l.slots[new_row.0 as usize].rendered, None);
        assert_eq!(
            binds
                .iter()
                .filter(|b| l.slots[b.0 as usize].rendered != Some(b.1))
                .count(),
            1
        );
    }

    #[test]
    fn rows_out_of_the_window_move_their_measurements_and_cells() {
        let moves = || {
            // Row 2 moves past the window, row 60 (never shown) to the end.
            let old: Vec<u32> = (0..100).collect();
            let mut new: Vec<u32> = old.iter().copied().filter(|&k| k != 2 && k != 60).collect();
            new.insert(80, 2);
            new.push(60);
            ListDiff::new(&old, &new).unwrap()
        };
        let mut l = with_cells(100, 0.0);
        l.measured(60, 90.0);
        let slots = l.slots.len();
        l.reorder(&moves());
        assert_eq!(l.row_extent(99), 90.0);
        assert_eq!(l.row_extent(59), 50.0);
        // Row 2's cell, out of the window, shows the row that came in.
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        assert_eq!(l.slots.len(), slots);
        // A row that holds the focus keeps its cell wherever it goes.
        let mut l = with_cells(100, 0.0);
        let slot = l.by_index[&2];
        l.set_kept(vec![2]);
        l.reorder(&moves());
        binds.clear();
        l.update_window(&mut binds, None);
        assert_eq!(l.slots[slot as usize].ready(), Some(80));
        assert_eq!(l.slots.len(), slots + 1, "the row that came in");
        assert!(binds.iter().all(|b| b.0 != slot || b.1 == 80), "{binds:?}");
    }

    #[test]
    fn repeated_keys_pair_up_and_keep_their_cells() {
        let mut l = with_cells(12, 0.0);
        let before = shown(&l);
        let old = [7, 7, 1, 2, 3, 4, 5, 6, 8, 9, 10, 11];
        let new = [1, 7, 2, 7, 3, 4, 5, 6, 8, 9, 10, 11];
        let diff = ListDiff::new(&old, &new).unwrap();
        l.reorder(&diff);
        let follow = |(cell, i): (u32, u32)| (cell, diff.new_index(i).unwrap().0);
        let mut expected: Vec<_> = before.into_iter().map(follow).collect();
        expected.sort_unstable();
        assert_eq!(shown(&l), expected);
        // A diff of other rows than the list's: all of them are new.
        l.reorder(&ListDiff::new(&[1, 2], &[2, 1]).unwrap());
        assert_eq!(l.count, 2);
        assert!(shown(&l).is_empty());
    }

    #[test]
    fn moves_keep_the_first_visible_row_in_place() {
        // Row 20 at the top, 10 points scrolled into it.
        let mut l = with_cells(100, 1010.0);
        let first = l.item_at(20) - l.offset;
        // A row below moves to the top: row 20 (now 21) stays on screen.
        let (old, new) = moved_row(100, 50, 0);
        l.reorder(&ListDiff::new(&old, &new).unwrap());
        assert_eq!(l.item_at(21) - l.offset, first);
        assert_eq!(l.take_splice_anchor(), 50.0);
        // The first visible row itself moves to the top: the rows after it
        // stay where they were, rather than following it.
        let next = l.item_at(22) - l.offset;
        let (old, new) = moved_row(100, 21, 0);
        l.reorder(&ListDiff::new(&old, &new).unwrap());
        assert_eq!(l.item_at(22) - l.offset, next);
        // A row above moves below the viewport: the visible rows stay.
        let (old, new) = moved_row(100, 3, 90);
        l.reorder(&ListDiff::new(&old, &new).unwrap());
        assert_eq!(l.item_at(21) - l.offset, next);
        assert_eq!(l.take_splice_anchor(), -50.0);
    }

    /// Row 20 at the top with 30 of its 50 points scrolled past: row 21 is
    /// the first row that starts in view, 20 points down.
    fn cut_by_the_viewport() -> ListState {
        with_cells(100, 1030.0)
    }

    #[test]
    fn a_change_right_after_a_row_cut_by_the_viewport_keeps_the_rows_below() {
        // Rows arrive right after row 20: row 21 (now 23) stays, and row 20
        // moves up out of view instead.
        let mut l = cut_by_the_viewport();
        l.splice(21, 0, 2);
        assert_eq!(l.item_at(23) - l.offset, 20.0);
        assert_eq!(l.take_splice_anchor(), 100.0);
        // Row 20 itself goes: row 21 (now 20) stays.
        let mut l = cut_by_the_viewport();
        l.splice(20, 1, 0);
        assert_eq!(l.item_at(20) - l.offset, 20.0);
        assert_eq!(l.take_splice_anchor(), -50.0);
        // A row from below moves in right after row 20: row 21 (now 22)
        // stays.
        let mut l = cut_by_the_viewport();
        let (old, new) = moved_row(100, 60, 21);
        l.reorder(&ListDiff::new(&old, &new).unwrap());
        assert_eq!(l.item_at(22) - l.offset, 20.0);
        assert_eq!(l.take_splice_anchor(), 50.0);
    }

    #[test]
    fn changes_elsewhere_keep_their_anchoring_by_a_row_cut_by_the_viewport() {
        // Below the first row that starts in view, only the rows below the
        // change move.
        let mut l = cut_by_the_viewport();
        l.splice(22, 0, 2);
        assert_eq!((l.offset, l.take_splice_anchor()), (1030.0, 0.0));
        let mut l = cut_by_the_viewport();
        let (old, new) = moved_row(100, 60, 22);
        l.reorder(&ListDiff::new(&old, &new).unwrap());
        assert_eq!((l.offset, l.take_splice_anchor()), (1030.0, 0.0));
        // Above the cut row, it keeps its place with the rows below it.
        let mut l = cut_by_the_viewport();
        l.splice(5, 0, 2);
        assert_eq!(l.item_at(22) - l.offset, -30.0);
        assert_eq!(l.item_at(23) - l.offset, 20.0);
        // A row starting at the viewport's start, a pixel's rounding away:
        // a change right after it moves the rows below.
        let mut l = with_cells(100, 1000.5);
        l.splice(21, 0, 2);
        assert_eq!((l.offset, l.take_splice_anchor()), (1000.5, 0.0));
        // At its start the list stays there: the rows that arrive show.
        let mut l = with_cells(100, 0.0);
        l.splice(0, 0, 2);
        assert_eq!((l.offset, l.take_splice_anchor()), (0.0, 0.0));
        // A row taller than the viewport, no row starting in view: the rows
        // below a change after it move.
        let mut l = list(100, 50.0, 400.0);
        l.measured(20, 600.0);
        l.offset = 1100.0;
        l.splice(21, 0, 2);
        assert_eq!((l.offset, l.take_splice_anchor()), (1100.0, 0.0));
        l.splice(10, 0, 2);
        assert_eq!(l.item_at(22) - l.offset, -100.0);
    }

    #[test]
    fn a_change_of_columns_keeps_the_first_visible_item_in_place() {
        let mut l = list(90, 50.0, 400.0);
        l.set_columns(9);
        // Row 4 (items 36 to 44) at the top.
        l.offset = 200.0;
        assert_eq!(l.item_at(36) - l.offset, 0.0);
        // Five columns: item 36 is in row 7, and still at the top.
        l.set_columns(5);
        assert_eq!(l.item_at(36), 350.0);
        assert_eq!(l.offset, 350.0);
        assert_eq!(l.take_splice_anchor(), 150.0);
        // Back to nine: item 36 again, not the first of the row it was in
        // (35), so resizing back and forth does not drift.
        l.set_columns(9);
        assert_eq!(l.offset, 200.0);
        l.set_columns(7);
        l.set_columns(4);
        l.set_columns(9);
        assert_eq!(l.offset, 200.0);
        // A new estimate for the rows not measured keeps it too.
        l.set_estimated(60.0);
        assert_eq!(l.offset, 240.0);
        l.set_estimated(50.0);
        // Scrolled to another row, its first item is kept.
        l.offset = 100.0;
        l.set_columns(5);
        assert_eq!(l.offset, 50.0 * (18 / 5) as f32);
        // At the top it stays at the top.
        let mut l = list(90, 50.0, 400.0);
        l.set_columns(9);
        l.set_columns(5);
        assert_eq!(l.offset, 0.0);
    }

    #[test]
    fn paced_lists_bind_the_viewport_now_and_the_overscan_ahead_first() {
        let mut l = list(1000, 50.0, 400.0);
        l.paced = true;
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        let now: Vec<u32> = binds.iter().map(|b| b.1).collect();
        assert_eq!(now, (0..8).collect::<Vec<_>>(), "the viewport");
        assert!(l.has_paced());
        binds.clear();
        assert_eq!(l.take_paced(3, &mut binds), 3);
        assert_eq!(binds.iter().map(|b| b.1).collect::<Vec<_>>(), [8, 9, 10]);
        while l.take_paced(100, &mut binds) > 0 {}
        assert!(!l.has_paced());

        // The platform reports the scroll: scrolling up by 50, the
        // viewport and four steps above it bind now; the rest above comes
        // before what is below.
        l.reported(2000.0, 0);
        l.update_window(&mut binds, None);
        while l.take_paced(100, &mut binds) > 0 {}
        l.reported(1950.0, 0);
        binds.clear();
        l.update_window(&mut binds, None);
        // 1600..2800 was bound already; 1550..1600 is new and, above
        // 1750, waits.
        assert_eq!(binds, []);
        // A jump binds its viewport only.
        l.reported(5000.0, 0);
        l.update_window(&mut binds, None);
        let now: Vec<u32> = binds.iter().map(|b| b.1).collect();
        assert_eq!(now, (100..108).collect::<Vec<_>>());
        // A step up before the overscan bound: the viewport (4975..5375)
        // and four steps ahead (4875..4975) bind now ...
        l.reported(4975.0, 0);
        binds.clear();
        l.update_window(&mut binds, None);
        let now: Vec<u32> = binds.iter().map(|b| b.1).collect();
        assert_eq!(now, (97..100).collect::<Vec<_>>());
        // ... the rest above before what is below.
        binds.clear();
        l.take_paced(3, &mut binds);
        assert_eq!(binds.iter().map(|b| b.1).collect::<Vec<_>>(), [96, 95, 94]);
    }

    /// Uneven steps (wheel notches, touchpad events bunched into frames)
    /// bind as far ahead as the fast ones while the scroll goes on the same
    /// way; a turn or a jump starts over from the step itself.
    #[test]
    fn a_fast_step_keeps_the_rows_ahead_binding_through_slow_ones() {
        assert_eq!(next_lead(0.0, 80.0, 400.0), 80.0);
        assert_eq!(next_lead(80.0, 20.0, 400.0), 60.0);
        assert_eq!(next_lead(60.0, 100.0, 400.0), 100.0);
        assert_eq!(next_lead(100.0, -20.0, 400.0), -20.0);
        assert_eq!(next_lead(-20.0, -10.0, 400.0), -15.0);
        // After a jump, the next step binds ahead of the viewport again.
        assert_eq!(next_lead(3000.0, 20.0, 400.0), 20.0);

        let mut l = list(1000, 50.0, 400.0);
        l.paced = true;
        let mut binds = Vec::new();
        l.reported(1000.0, 0);
        l.update_window(&mut binds, None);
        while l.take_paced(100, &mut binds) > 0 {}
        // A step of 100, then one of 10: the span ahead of the viewport is
        // four steps of the 75 kept, 300, not of the 10.
        l.reported(1100.0, 0);
        l.update_window(&mut binds, None);
        l.reported(1110.0, 0);
        binds.clear();
        l.update_window(&mut binds, None);
        assert!(binds.is_empty(), "{binds:?}");
        assert_eq!(l.urgent_span(l.natural_offset()), (1110.0, 1810.0));
    }

    /// A list at its start shows the rows that arrive above its first one,
    /// as a browser does; scrolled past it, the visible rows keep their
    /// place; loading pages at its start, they keep it there too.
    #[test]
    fn a_list_at_its_start_shows_the_rows_inserted_above_the_first() {
        let mut l = list(10, 50.0, 400.0);
        l.splice(0, 0, 3);
        assert_eq!((l.offset, l.take_splice_anchor()), (0.0, 0.0));
        l.offset = 100.0;
        l.splice(0, 0, 2);
        assert_eq!((l.offset, l.take_splice_anchor()), (200.0, 100.0));
        // The page a list loads at its start prepends must not show, or
        // the list would ask for the next at once.
        let mut l = list(10, 50.0, 400.0);
        l.loads_at_start = true;
        l.splice(0, 0, 3);
        assert_eq!((l.offset, l.take_splice_anchor()), (150.0, 150.0));
    }

    #[test]
    fn splices_tell_bound_cells_their_index_and_forget_gone_items() {
        let mut l = list(100, 50.0, 400.0);
        l.paced = true;
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        for &(slot, index) in &binds {
            l.add_slot_cell(CellSlot::Item(slot), 100 + slot);
            l.rendered(100 + slot, index);
        }
        // Overscan cells wait; one row arrives at the top.
        l.splice(0, 0, 1);
        binds.clear();
        l.update_window(&mut binds, None);
        // Every bound cell learns its new index, at once, and the new row
        // binds with them: the list is at its start, so the row shows. The
        // cells waiting below still wait: nothing of the user's moved.
        let now: Vec<u32> = binds.iter().map(|b| b.1).collect();
        assert_eq!(now, [1, 2, 3, 4, 5, 6, 7, 8, 0], "{binds:?}");
        assert!(l.has_paced());
        // The data shrinks under the cells still waiting: none is asked
        // for an item that is gone.
        l.splice(3, 98, 0);
        binds.clear();
        l.update_window(&mut binds, None);
        while l.take_paced(100, &mut binds) > 0 {}
        assert!(binds.iter().all(|&(_, i)| i < 3), "{binds:?}");
    }

    #[test]
    fn an_animated_pin_ends_when_the_list_moves_away_from_it() {
        let mut l = list(100, 50.0, 400.0);
        l.offset = 500.0;
        l.pin(Some(PinTarget::End), 4600.0, true, false);
        l.issue_scroll_to(4600.0, true);
        // Pre-ack report stays at the reported position without teleporting to
        // the animation target or cancelling the pin.
        l.reported(520.0, 0);
        assert_eq!(l.offset, 520.0);
        assert!(l.pinned());
        l.reported(3000.0, 1);
        l.reported(3500.0, 1);
        // Rows above measured: the web moves only where the animation
        // goes, not where the list is.
        l.measured(0, 150.0);
        assert_eq!(l.follow_pin(100.0), Follow::Stay);
        l.issue_scroll_by(100.0);
        l.reported(3500.0, 2);
        assert!(l.pinned(), "anchoring is no move away");
        l.reported(3900.0, 2);
        assert!(l.pinned());
        // A wheel turns it back.
        l.reported(3700.0, 2);
        assert!(!l.pinned());
    }

    #[test]
    fn pins_follow_until_landed_measured_or_scrolled_away() {
        let mut l = list(100, 50.0, 400.0);
        // An animated scroll to the end: retargeted when the end moves,
        // corrected once it landed.
        l.pin(Some(PinTarget::End), 4600.0, true, false);
        l.issue_scroll_to(4600.0, true);
        l.measured(99, 90.0);
        assert_eq!(
            l.follow_pin(0.0),
            Follow::To {
                offset: 4640.0,
                animated: true
            }
        );
        l.issue_scroll_to(4640.0, true);
        l.reported(3000.0, 2);
        assert!(l.pinned(), "in flight");
        l.reported(4640.0, 2);
        l.measured(98, 60.0);
        assert_eq!(l.follow_pin(0.0), Follow::By(10.0));
        assert_eq!(l.offset, 4650.0);
        assert!(l.pinned(), "rows in the viewport not measured yet");
        // The user scrolls away: the pin ends.
        l.reported(4000.0, 2);
        assert!(!l.pinned());
        // Splices end it too when the list is not following its end.
        l.pin(Some(PinTarget::End), 4650.0, false, false);
        l.splice(0, 1, 0);
        assert!(!l.pinned());

        // When autoscroll-to-bottom is active, live tail splices keep an
        // in-flight scrollToEnd pin alive until visible rows finish measuring.
        let mut live = list(20, 50.0, 400.0);
        live.follow_end = Some(24.0);
        live.pin(Some(PinTarget::End), 600.0, false, false);
        live.splice(20, 0, 2);
        assert!(live.pinned());
        live.measured(21, 90.0);
        assert!(matches!(live.follow_pin(0.0), Follow::By(d) if d > 0.0));
        assert_eq!(live.offset, live.own_end());

        // Forwarded relative correction shifts a running native animation's
        // destination too; the owner must not retarget that same change.
        let mut l = list(100, 50.0, 400.0);
        l.pin(Some(PinTarget::End), 4600.0, true, false);
        l.issue_scroll_to(4600.0, true);
        l.measured(99, 70.0);
        l.anchor_by(20.0);
        l.issue_scroll_by(20.0);
        assert_eq!(l.follow_pin(0.0), Follow::Stay);
        l.reported(4620.0, 2);
        l.measured(98, 60.0);
        assert_eq!(l.follow_pin(0.0), Follow::By(10.0));
    }

    /// A list in its parent's viewport, 100 rows of 50, starting `start`
    /// down a page of `max + 400` in a 400 pt viewport scrolled to
    /// `offset`.
    fn in_page(start: f32, offset: f32, max: f32) -> ListState {
        let mut l = list(100, 50.0, 0.0);
        l.set_parent(true);
        l.set_outer(start, offset, 400.0, 0.0, max, true);
        l
    }

    fn bound(l: &ListState) -> Vec<u32> {
        let mut bound: Vec<u32> = l.slots.iter().filter_map(|s| s.index).collect();
        bound.sort_unstable();
        bound
    }

    #[test]
    fn in_a_page_the_window_is_the_viewport_over_the_list() {
        // The list starts 100 below the viewport's top: its offset is
        // -100, and the rows from its start to 700 (the viewport and the
        // overscan below it) render.
        let mut l = in_page(100.0, 0.0, 4700.0);
        assert_eq!(l.offset, -100.0);
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        assert_eq!(bound(&l), (0..=14).collect::<Vec<_>>());
        // Entirely below the viewport and its overscan: nothing.
        let mut l = in_page(1000.0, 0.0, 4700.0);
        l.update_window(&mut binds, None);
        assert!(bound(&l).is_empty());
        // Scrolled past: nothing either.
        let mut l = in_page(0.0, 5500.0, 6000.0);
        l.update_window(&mut binds, None);
        assert!(bound(&l).is_empty());
    }

    #[test]
    fn in_a_page_load_more_fires_as_the_lists_end_nears() {
        // 20 rows (1000) below a 1000 pt header.
        let mut l = list(20, 50.0, 0.0);
        l.set_parent(true);
        let mut binds = Vec::new();
        for (offset, fires) in [(0.0, false), (1100.0, false), (1300.0, true)] {
            l.set_outer(1000.0, offset, 400.0, 0.0, 1600.0, true);
            assert_eq!(l.update_window(&mut binds, None).end, fires, "at {offset}");
        }
    }

    #[test]
    fn in_a_page_only_changes_above_the_viewport_scroll_it() {
        // The list's start shows: rows growing move what is below them.
        let mut l = in_page(100.0, 0.0, 4700.0);
        assert_eq!(l.measured(0, 80.0), 0.0);
        l.splice(0, 0, 3);
        assert_eq!(l.take_splice_anchor(), 0.0);
        // Scrolled 1000 into it: a row above the viewport keeps the visible
        // rows in place, one in it does not.
        let mut l = in_page(100.0, 1100.0, 4700.0);
        assert_eq!(l.offset, 1000.0);
        assert_eq!(l.measured(2, 80.0), 30.0);
        assert_eq!(l.measured(25, 80.0), 0.0);
        l.splice(0, 0, 2);
        assert_eq!(l.take_splice_anchor(), 100.0);
    }

    #[test]
    fn in_a_page_scroll_targets_are_clamped_by_the_page() {
        // The page scrolls 4700: from the list's start, 100 down, it
        // reaches -100 to 4600 of the list.
        let l = in_page(100.0, 0.0, 4700.0);
        assert_eq!(l.offset_for_index(10, 0.0, 0.0), 500.0);
        assert_eq!(l.offset_for_index(99, 0.0, 0.0), 4600.0);
        assert_eq!(l.offset_for_index(0, 1.0, 0.0), -100.0);
        // The end of the list at the end of the viewport.
        assert_eq!(l.end_offset(), 4600.0);
        assert_eq!(l.clamped(-500.0), -100.0);
    }

    #[test]
    fn in_a_page_what_needs_a_scroll_view_of_its_own_is_off() {
        let mut l = list(100, 50.0, 400.0);
        l.set_inverted(true);
        l.set_sticky(vec![0]);
        l.set_parent(true);
        // Sticky rows stay: they stick to the view around the list.
        assert!(!l.inverted && l.sticky_enabled());
        assert_eq!(l.ignored, ignored::INVERTED);
        l.set_follow_end(Some(10.0), false);
        assert_eq!(l.follow_end, None);
        assert_ne!(l.ignored & ignored::FOLLOW_END, 0);
    }

    #[test]
    fn back_to_its_own_scroll_view_a_list_gets_back_what_parent_mode_set_aside() {
        let mut l = list(100, 50.0, 400.0);
        l.set_inverted(true);
        l.set_follow_end(Some(10.0), false);
        l.set_parent(true);
        l.set_parent(false);
        assert!(l.inverted);
        assert_eq!(l.follow_end, Some(10.0));
    }

    #[test]
    fn in_a_page_sticky_rows_travel_in_the_pages_offsets_to_the_lists_end() {
        // 100 rows of 50 from 100 down the page; rows 0 and 30 stick 20
        // below its top.
        let mut l = in_page(100.0, 0.0, 4700.0);
        l.set_sticky(vec![0, 30]);
        l.set_sticky_offset(20.0);
        // Row 0 sticks from 80 (its 100 less 20) until row 30 pushes it out.
        assert_eq!(
            l.sticky_range(0, 1, 50.0),
            StickyRange {
                cell: 1,
                start: 80.0,
                end: 100.0 + 1500.0 - 50.0 - 20.0,
                offset: None,
                pinned: false,
            }
        );
        // The last one stops with its bottom at the list's end (5100).
        let last = l.sticky_range(30, 2, 50.0);
        assert_eq!(last.start, 100.0 + 1500.0 - 20.0);
        assert_eq!(last.end, 100.0 + 5000.0 - 50.0 - 20.0);
        // Pinned in list coordinates, as in a list of its own.
        l.set_outer(100.0, 1700.0, 400.0, 0.0, 4700.0, true);
        assert_eq!(l.active_sticky(), Some(30));
    }

    #[test]
    fn in_a_page_a_pin_survives_the_list_moving_in_the_page() {
        let mut l = in_page(100.0, 600.0, 4700.0);
        l.pin(
            Some(PinTarget::Index {
                index: 10,
                view_position: 0.0,
                view_offset: 0.0,
            }),
            500.0,
            false,
            false,
        );
        // A header above the list grows by 40: the page did not scroll,
        // the list moved.
        l.set_outer(140.0, 600.0, 400.0, 0.0, 4740.0, true);
        assert!(l.pinned());
        // The user scrolls.
        l.set_outer(140.0, 900.0, 400.0, 0.0, 4740.0, true);
        assert!(!l.pinned());
    }

    #[test]
    fn scroll_to_index() {
        let mut l = list(100, 50.0, 400.0);
        assert_eq!(l.offset_for_index(10, 0.0, 0.0), 500.0);
        assert_eq!(l.offset_for_index(10, 0.5, 0.0), 500.0 - 175.0);
        assert_eq!(l.offset_for_index(99, 0.0, 0.0), 5000.0 - 400.0);
        l.set_inverted(true);
        // Item 0 at the bottom of the viewport.
        assert_eq!(l.offset_for_index(0, 0.0, 0.0), 4600.0);
    }

    /// Binds the window and confirms what it asked, as the runtime does:
    /// the cells it made, by slot.
    fn bind_all(l: &mut ListState, binds: &mut Vec<(u32, u32)>) {
        binds.clear();
        l.update_window(binds, None);
        for &(slot, index) in binds.iter() {
            if l.slots[slot as usize].cell == u32::MAX {
                l.add_slot_cell(CellSlot::Item(slot), 100 + slot);
            }
            l.rendered(100 + slot, index);
        }
    }

    #[test]
    fn items_take_back_the_free_cell_that_still_shows_them() {
        let mut l = list(100, 50.0, 400.0);
        let mut binds = Vec::new();
        l.offset = 1000.0;
        bind_all(&mut l, &mut binds);
        let cells = |l: &ListState| -> Vec<(u32, u32)> {
            let mut c: Vec<_> = l
                .slots
                .iter()
                .filter_map(|s| s.index.map(|i| (i, s.cell)))
                .collect();
            c.sort_unstable();
            c
        };
        let before = cells(&l);
        // The viewport shrinks (a panel shows below the list), then grows
        // back: the rows at the edges leave the window, then return.
        l.viewport = 200.0;
        bind_all(&mut l, &mut binds);
        assert!(cells(&l).len() < before.len());
        l.viewport = 400.0;
        bind_all(&mut l, &mut binds);
        assert_eq!(cells(&l), before, "each row is back in its own cell");
        assert!(binds.is_empty(), "nothing to bind again: {binds:?}");
        // Scrolled a little, the window gives other rows the free cells.
        l.offset = 1200.0;
        bind_all(&mut l, &mut binds);
        assert!(!binds.is_empty());
    }

    #[test]
    fn free_cells_follow_their_items_through_splices() {
        let mut l = list(100, 50.0, 400.0);
        let mut binds = Vec::new();
        l.offset = 1000.0;
        bind_all(&mut l, &mut binds);
        let cell_of =
            |l: &ListState, i: u32| l.slots.iter().find(|s| s.index == Some(i)).map(|s| s.cell);
        let last = l.slots.iter().filter_map(|s| s.index).max().unwrap();
        let own = cell_of(&l, last).unwrap();
        // The window shrinks: the last row's cell is free, still showing it.
        l.viewport = 200.0;
        bind_all(&mut l, &mut binds);
        assert_eq!(cell_of(&l, last), None);
        // Two rows arrive at the top: the free cell is told its row's new
        // index, and gets it back when the window grows again.
        l.splice(0, 0, 2);
        binds.clear();
        l.update_window(&mut binds, None);
        let slot = l.slots.iter().position(|s| s.cell == own).unwrap() as u32;
        assert!(binds.contains(&(slot, last + 2)), "{binds:?}");
        l.viewport = 400.0;
        bind_all(&mut l, &mut binds);
        assert_eq!(cell_of(&l, last + 2), Some(own));
        assert!(!binds.iter().any(|&(s, _)| s == slot), "{binds:?}");
        // A free cell whose row went shows the row now at its index, which
        // no other cell shows: that row takes it back as it is.
        l.viewport = 200.0;
        bind_all(&mut l, &mut binds);
        assert_eq!(cell_of(&l, last + 2), None);
        l.splice(last + 2, 1, 0);
        let s = l.slots[slot as usize];
        assert_eq!(
            (s.rendered, s.requested, s.stale),
            (Some(last + 2), Some(last + 2), false)
        );
        l.viewport = 400.0;
        bind_all(&mut l, &mut binds);
        assert_eq!(cell_of(&l, last + 2), Some(own));
        assert!(!binds.iter().any(|&(s, _)| s == slot), "{binds:?}");
        // One whose index a row moved to with its own cell shows nothing of
        // its own: it is bound again before it shows.
        l.viewport = 200.0;
        bind_all(&mut l, &mut binds);
        let spare = |l: &ListState, i: u32| {
            (l.slots.iter())
                .position(|s| s.index.is_none() && s.requested == Some(i))
                .unwrap()
        };
        let (before, mine) = (spare(&l, last + 1), spare(&l, last + 2));
        l.splice(last + 1, 1, 0);
        let s = l.slots[before];
        assert_eq!((s.rendered, s.requested, s.stale), (None, None, true));
        let s = l.slots[mine];
        assert_eq!((s.rendered, s.requested), (Some(last + 1), Some(last + 1)));
    }

    #[test]
    fn kept_items_stay_rendered_out_of_the_window() {
        let mut l = list(100, 50.0, 400.0);
        l.set_kept(vec![2]);
        l.offset = 3000.0;
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        let bound = |l: &ListState, i: u32| l.slots.iter().any(|s| s.index == Some(i));
        assert!(bound(&l, 2), "{binds:?}");
        assert!(!bound(&l, 3));
        // An item inserted before it moves it along.
        l.splice(0, 0, 1);
        binds.clear();
        l.update_window(&mut binds, None);
        assert!(bound(&l, 3) && !bound(&l, 2), "{binds:?}");
        l.set_kept(Vec::new());
        binds.clear();
        l.update_window(&mut binds, None);
        assert!(!bound(&l, 3));
    }

    /// An inverted chat scrolled into its history (rows 84..92 on screen),
    /// laid out as the core lays it out: measurements, then the splice's
    /// scroll, then `anchor_end`. Returns where row 84 is on screen.
    fn inverted_history(loads_at_start: bool) -> ListState {
        let mut l = list(100, 50.0, 400.0);
        l.set_inverted(true);
        l.loads_at_start = loads_at_start;
        l.anchor_end(0.0);
        l.reported(400.0, 0);
        l
    }

    fn lay_out(l: &mut ListState, measured: &[(u32, f32)]) {
        let mut kept = 0.0;
        for &(i, size) in measured {
            kept += l.measured(i, size);
        }
        l.offset += kept;
        // As the core: the splice already moved the offset.
        let spliced = l.take_splice_anchor();
        l.anchor_end(kept + spliced);
    }

    #[test]
    fn follow_end_list_near_its_start_keeps_a_page_prepended_above() {
        // #1459: a chat that loads older pages at its start, with
        // `maintainVisibleContentPosition`, must not follow the end when a
        // page lands above the reader.
        let mut l = list(12, 66.0, 449.0);
        l.follow_end = Some(100.0);
        lay_out(&mut l, &(0..12).map(|i| (i, 66.0)).collect::<Vec<_>>());
        l.reported(30.0, 0);
        lay_out(&mut l, &[]);
        let before = l.to_content(l.item_at(0), 66.0) - l.offset;
        l.splice(0, 0, 6);
        lay_out(&mut l, &(0..6).map(|i| (i, 66.0)).collect::<Vec<_>>());
        let end = l.content_len() - l.viewport;
        assert!(
            l.offset < end - 100.0,
            "offset {} followed the end {end}",
            l.offset
        );
        assert_eq!(l.to_content(l.item_at(6), 66.0) - l.offset, before);
    }

    fn on_screen(l: &ListState, i: u32) -> f32 {
        l.to_content(l.item_at(i), 50.0) - l.offset
    }

    #[test]
    fn inverted_page_and_row_above_viewport_measured_in_one_layout() {
        // #1238: a page of older rows and a row above the viewport (in the
        // overscan) taking its height in the same layout.
        let mut l = inverted_history(true);
        let before = on_screen(&l, 84);
        l.splice(100, 0, 10);
        lay_out(&mut l, &[(93, 80.0)]);
        assert_eq!(on_screen(&l, 84), before);
    }

    #[test]
    fn inverted_page_and_row_above_viewport_in_separate_layouts() {
        let mut l = inverted_history(true);
        let before = on_screen(&l, 84);
        l.splice(100, 0, 10);
        lay_out(&mut l, &[]);
        assert_eq!(on_screen(&l, 84), before);
        lay_out(&mut l, &[(93, 80.0)]);
        assert_eq!(on_screen(&l, 84), before);
    }

    #[test]
    fn inverted_page_with_rows_below_and_above_viewport_in_one_layout() {
        // A row below the viewport grows too: the visible rows still stay.
        let mut l = inverted_history(true);
        let before = on_screen(&l, 84);
        l.splice(100, 0, 10);
        lay_out(&mut l, &[(80, 80.0), (93, 80.0)]);
        assert_eq!(on_screen(&l, 84), before);
    }

    #[test]
    fn inverted_without_load_more_at_start_keeps_its_distance_from_the_end() {
        let mut l = inverted_history(false);
        let distance = l.content_len() - l.offset;
        l.splice(100, 0, 10);
        lay_out(&mut l, &[(93, 80.0), (80, 80.0)]);
        // Row 80, below the viewport, moves the visible rows up by its
        // growth, as a list that keeps its distance from the end does.
        assert_eq!(l.content_len() - l.offset, distance);
    }

    #[test]
    fn inverted_at_its_start_follows_the_newest_row() {
        let mut l = inverted_history(true);
        l.reported(l.anchored_end, 0);
        l.splice(100, 0, 10);
        lay_out(&mut l, &[(0, 80.0), (8, 80.0)]);
        // Still at the end: item 0 shows at the bottom.
        assert_eq!(l.offset, l.content_len() - l.viewport);
    }

    /// An inverted chat that loads at its start, its rows 0..10 measured,
    /// scrolled `natural` points up from its end.
    fn inverted_near_its_end(natural: f32) -> ListState {
        let mut l = inverted_history(true);
        l.reported(l.anchored_end, 0);
        lay_out(&mut l, &(0..10).map(|i| (i, 50.0)).collect::<Vec<_>>());
        l.reported(l.anchored_end - natural, 0);
        lay_out(&mut l, &[]);
        l
    }

    /// Where the top of item `i` is on screen.
    fn top_on_screen(l: &ListState, i: u32) -> f32 {
        let size = l.row_size(l.row_of(i));
        l.to_content(l.item_at(i), size) - l.offset
    }

    #[test]
    fn inverted_scrolled_up_keeps_the_top_of_a_row_growing_at_its_bottom() {
        // The newest row shows its top above the viewport's bottom, 20 of
        // its points below it: a reply streaming into it grows it below
        // the viewport, and nothing on screen moves.
        let mut l = inverted_near_its_end(20.0);
        let (newest, above) = (top_on_screen(&l, 0), top_on_screen(&l, 1));
        assert!(newest > 300.0 && newest < 400.0, "{newest}");
        for size in [80.0, 140.0, 141.5] {
            lay_out(&mut l, &[(0, size)]);
            assert_eq!(top_on_screen(&l, 0), newest, "{size}");
            assert_eq!(top_on_screen(&l, 1), above, "{size}");
        }
        // A row whole in view grows the same way: the rows above it stay,
        // those below it (newer) move down.
        let (row, older, newer) = (
            top_on_screen(&l, 3),
            top_on_screen(&l, 4),
            top_on_screen(&l, 2),
        );
        lay_out(&mut l, &[(3, 90.0)]);
        assert_eq!(top_on_screen(&l, 3), row);
        assert_eq!(top_on_screen(&l, 4), older);
        assert_eq!(top_on_screen(&l, 2), newer + 40.0);
        // So does one that shrinks.
        lay_out(&mut l, &[(3, 60.0)]);
        assert_eq!(top_on_screen(&l, 4), older);
        assert_eq!(top_on_screen(&l, 2), newer + 10.0);
    }

    #[test]
    fn inverted_scrolled_up_lets_rows_measured_first_or_cut_at_the_top_grow_up() {
        // Rows scrolled into view at the top, measured for the first time,
        // and a row the top of the viewport cuts through keep the rows
        // below them (on screen) in place, as before.
        let mut l = inverted_near_its_end(20.0);
        let below = top_on_screen(&l, 7);
        lay_out(&mut l, &[(8, 70.0)]);
        assert_eq!(top_on_screen(&l, 7), below);
        let below = top_on_screen(&l, 9);
        lay_out(&mut l, &[(10, 70.0)]);
        assert_eq!(top_on_screen(&l, 9), below);
    }

    #[test]
    fn inverted_at_its_end_follows_a_growing_newest_row() {
        let mut l = inverted_near_its_end(0.0);
        lay_out(&mut l, &[(0, 120.0)]);
        assert_eq!(l.offset, l.content_len() - l.viewport);
    }

    #[test]
    fn inverted_without_load_more_at_start_keeps_its_distance_from_the_end_as_rows_grow() {
        let mut l = inverted_near_its_end(20.0);
        l.loads_at_start = false;
        let distance = l.content_len() - l.offset;
        lay_out(&mut l, &[(0, 120.0), (3, 90.0)]);
        assert_eq!(l.content_len() - l.offset, distance);
    }

    #[test]
    fn list_not_inverted_keeps_rows_when_rows_above_are_measured() {
        let mut l = list(100, 50.0, 400.0);
        l.reported(1000.0, 0);
        let at = |l: &ListState| l.item_at(25) - l.offset;
        let before = at(&l);
        l.splice(100, 0, 10);
        lay_out(&mut l, &[(15, 80.0), (30, 80.0)]);
        assert_eq!(at(&l), before);
    }

    #[test]
    fn repeated_scroll_to_collapses_pending_while_preserving_replay_and_shown() {
        let mut l = list(100, 50.0, 400.0);
        l.issue_scroll_by(30.0);
        l.issue_scroll_to(100.0, true);
        l.issue_scroll_to(200.0, true);
        l.issue_scroll_to(300.0, true);
        assert_eq!(l.issued, 4);
        assert_eq!(
            l.pending,
            vec![
                (1, PendingScroll::By(30.0)),
                (
                    4,
                    PendingScroll::To {
                        offset: 300.0,
                        animated: true,
                    }
                ),
            ]
        );
        // Replay uses the latest animated target while replay_shown preserves the
        // pre-animation relative shift and skips the unapplied animated jump.
        assert_eq!(replay(50.0, &l.pending), 300.0);
        assert_eq!(replay_shown(50.0, &l.pending), 80.0);

        // An instant ScrollTo supersedes every earlier pending entry.
        l.issue_scroll_to(400.0, false);
        assert_eq!(l.issued, 5);
        assert_eq!(
            l.pending,
            vec![(
                5,
                PendingScroll::To {
                    offset: 400.0,
                    animated: false,
                }
            )]
        );
        assert_eq!(replay(50.0, &l.pending), 400.0);
        assert_eq!(replay_shown(50.0, &l.pending), 400.0);

        // A stale report before seq 5 keeps the pending target; seq 5 settles it.
        l.reported(50.0, 4);
        assert!(!l.settled());
        assert_eq!(l.offset, 400.0);
        l.reported(400.0, 5);
        assert!(l.settled());
        assert_eq!(l.offset, 400.0);
    }

    #[test]
    fn pre_commit_scroll_report_preserves_uncommitted_splice_anchor() {
        let mut l = list(100, 50.0, 400.0);
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        l.reported(200.0, 0);
        assert_eq!(l.offset, 200.0);

        // Prepending two rows above the viewport shifts offset and accumulates
        // splice_anchor until commit emits ScrollBy.
        l.splice(0, 0, 2);
        assert_eq!(l.offset, 300.0);
        // A platform scroll report arriving before commit must keep the
        // uncommitted splice anchor instead of jumping back to pre-splice coords.
        l.reported(200.0, 0);
        assert_eq!(l.offset, 300.0);
        assert!(!l.settled());

        // A second pre-commit prepend compounds with the first.
        l.splice(0, 0, 1);
        assert_eq!(l.offset, 350.0);
        l.reported(210.0, 0);
        assert_eq!(l.offset, 360.0);
        assert!(!l.settled());

        // Commit hands the anchor off to PendingScroll::By; stale reports keep
        // the shifted offset, and the acked report settles cleanly.
        let anchor = l.take_splice_anchor();
        assert_eq!(anchor, 150.0);
        l.issue_scroll_by(anchor);
        l.reported(210.0, 0);
        assert_eq!(l.offset, 360.0);
        assert!(!l.settled());
        l.reported(360.0, 1);
        assert_eq!(l.offset, 360.0);
        assert!(l.settled());
    }

    /// Reference brute-force prefix sums and `find` matching the dense Fenwick semantics.
    fn brute_force_prefixes(raw: &[f32], estimated: f32, columns: u32, gap: f32) -> Vec<f64> {
        let mut out = vec![0.0];
        if raw.is_empty() {
            return out;
        }
        let gap = gap as f64;
        for chunk in raw.chunks(columns as usize) {
            let row_h = chunk
                .iter()
                .map(|&s| if s.is_nan() { estimated } else { s })
                .fold(0.0f32, f32::max);
            out.push(out.last().unwrap() + row_h as f64 + gap);
        }
        out
    }

    fn brute_force_find(prefixes: &[f64], y: f64) -> u32 {
        let n = prefixes.len().saturating_sub(1);
        if n == 0 || y.is_nan() || y < 0.0 {
            return 0;
        }
        let mut ans = 0usize;
        for (i, &prefix) in prefixes.iter().enumerate().take(n) {
            if prefix <= y {
                ans = i;
            } else {
                break;
            }
        }
        ans as u32
    }

    #[test]
    fn sparse_sizes_matches_brute_force_across_operations() {
        for columns in [1u32, 3] {
            let mut l = list(0, 40.0, 400.0);
            l.set_columns(columns);
            let mut raw: Vec<f32> = Vec::new();
            let mut gap = 0.0f32;

            let verify = |l: &ListState, raw: &[f32], gap: f32, tag: &str| {
                assert_eq!(l.count as usize, raw.len(), "{tag}");
                let expected = brute_force_prefixes(raw, l.estimated, l.columns, gap);
                assert_eq!(l.row_count() as usize, expected.len() - 1, "{tag}");
                assert!(
                    (l.rows_total() - *expected.last().unwrap()).abs() < 1e-9,
                    "{tag}: total {} != {}",
                    l.rows_total(),
                    expected.last().unwrap()
                );
                for (r, &exp) in expected.iter().enumerate() {
                    let got = l.row_prefix(r as u32);
                    assert!(
                        (got - exp).abs() < 1e-9,
                        "{tag}: prefix({r}) got {got} != {exp}"
                    );
                }
                // Check `find_row` on boundaries, negative, zero, midpoints, and past end.
                let mut probes = vec![
                    f64::NAN,
                    -100.0,
                    -0.001,
                    0.0,
                    0.5,
                    *expected.last().unwrap(),
                    *expected.last().unwrap() + 100.0,
                ];
                for &p in &expected {
                    probes.push((p - 0.125).max(0.0));
                    probes.push(p);
                    probes.push(p + 0.125);
                }
                for y in probes {
                    let got = l.find_row(y);
                    let exp = brute_force_find(&expected, y);
                    assert_eq!(got, exp, "{tag}: find({y}) got {got} != {exp}");
                }
            };

            // Empty list.
            verify(&l, &raw, gap, "empty");

            // Grow count, measure > est, < est, == est, 0.0, negative clamp, and NaN reset.
            l.set_count(220);
            raw.resize(220, f32::NAN);
            verify(&l, &raw, gap, "grow-220");

            // Insert measurements in reverse order to force multiple DeltaBlock splits.
            for i in (0..220u32).rev() {
                let s = match i % 7 {
                    0 => 0.0,      // zero-height row (duplicate offsets!)
                    1 => 0.0,      // consecutive zero-height rows
                    2 => 40.0,     // == estimated (delta == 0)
                    3 => 12.5,     // < estimated
                    4 => 95.25,    // > estimated
                    5 => -4.0,     // negative clamped to 0.0
                    _ => continue, // unmeasured
                };
                l.measured(i, s);
                raw[i as usize] = s;
            }
            verify(&l, &raw, gap, "reverse-measured-multi-block");

            // Reset selected measured items back to NaN (unmeasured).
            for i in [0u32, 1, 7, 14, 63, 64, 65, 130, 219] {
                l.measured(i, f32::NAN);
                raw[i as usize] = f32::NAN;
            }
            verify(&l, &raw, gap, "nan-reset");

            // Update estimated item size.
            l.set_estimated(27.5);
            verify(&l, &raw, gap, "set-estimated");

            // Update gap via content style.
            gap = 6.25;
            l.set_content(ListContentStyle {
                row_gap: px(gap),
                ..ListContentStyle::default()
            });
            verify(&l, &raw, gap, "set-gap");

            // Zero gap again with consecutive zero-height rows.
            gap = 0.0;
            l.set_content(ListContentStyle {
                row_gap: px(0.0),
                ..ListContentStyle::default()
            });
            verify(&l, &raw, gap, "zero-gap");

            // Splices: prepend, middle insert/delete, append, shrink.
            l.splice(0, 0, 5);
            raw.splice(0..0, std::iter::repeat_n(f32::NAN, 5));
            verify(&l, &raw, gap, "splice-prepend");

            l.splice(20, 13, 4);
            raw.splice(20..33, std::iter::repeat_n(f32::NAN, 4));
            verify(&l, &raw, gap, "splice-middle");

            l.splice(l.count, 0, 7);
            raw.resize(raw.len() + 7, f32::NAN);
            verify(&l, &raw, gap, "splice-append");

            l.set_count(95);
            raw.truncate(95);
            verify(&l, &raw, gap, "shrink-95");

            // Reorder: reverse (lazy ListDiff::of_keys).
            let old_keys: Vec<u64> = (0..l.count as u64).collect();
            let rev_keys: Vec<u64> = old_keys.iter().rev().copied().collect();
            let diff = ListDiff::of_keys(old_keys.into(), rev_keys.into()).unwrap();
            l.reorder(&diff);
            raw.reverse();
            verify(&l, &raw, gap, "reorder-reverse-lazy");

            // Reorder: permutation with deletes and inserts (eager ListDiff::new).
            let old_keys: Vec<u64> = (0..l.count as u64).collect();
            let mut new_keys: Vec<u64> = old_keys.iter().copied().filter(|k| k % 5 != 2).collect();
            new_keys.rotate_left(17);
            new_keys.splice(10..10, [10_000, 10_001, 10_002]);
            let diff = ListDiff::new(&old_keys, &new_keys).unwrap();
            let next_raw: Vec<f32> = new_keys
                .iter()
                .map(|&k| {
                    old_keys
                        .iter()
                        .position(|&o| o == k)
                        .map_or(f32::NAN, |i| raw[i])
                })
                .collect();
            l.reorder(&diff);
            raw = next_raw;
            verify(&l, &raw, gap, "reorder-permutation-eager");

            // Full replacement splice clears everything cleanly.
            l.splice(0, l.count, 10);
            raw = vec![f32::NAN; 10];
            verify(&l, &raw, gap, "full-replace");

            // Count to 0.
            l.set_count(0);
            raw.clear();
            verify(&l, &raw, gap, "clear-to-0");
        }
    }

    #[test]
    fn offsets_match_brute_force_through_random_estimates_and_measurements() {
        // A small LCG: the sequence is fixed, so a failure reproduces.
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move |n: u32| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((seed >> 33) % n as u64) as u32
        };
        const ESTIMATES: [f32; 5] = [12.5, 27.5, 40.0, 64.25, 101.0];
        // Rows measured at most estimates, at none (every change shifts the
        // deltas), and at one (a change to it drops deltas, one from it
        // rebuilds them).
        const SIZES: [[f32; 5]; 3] = [
            [0.0, 12.5, 27.5, 64.25, 120.0],
            [0.0, 8.0, 33.0, 55.75, 120.0],
            [0.0, -4.0, 33.0, 101.0, 120.0],
        ];
        for columns in [1u32, 2, 3, 5] {
            for sizes in SIZES {
                let mut l = list(0, 40.0, 400.0);
                l.set_columns(columns);
                l.set_count(400);
                let mut raw = vec![f32::NAN; 400];
                let mut gap = 0.0f32;
                for step in 0..3_000 {
                    match next(10) {
                        0 => l.set_estimated(ESTIMATES[next(5) as usize]),
                        1 => {
                            let i = next(l.count);
                            l.measured(i, f32::NAN);
                            raw[i as usize] = f32::NAN;
                        }
                        2 if step % 50 == 0 => {
                            let at = next(l.count + 1);
                            let removed = next(8).min(l.count - at);
                            let inserted = next(8);
                            l.splice(at, removed, inserted);
                            raw.splice(
                                at as usize..(at + removed) as usize,
                                std::iter::repeat_n(f32::NAN, inserted as usize),
                            );
                        }
                        2 if step % 50 == 1 => {
                            // Grows and shrinks, through partly filled last rows.
                            let count = 300 + next(200);
                            l.set_count(count);
                            raw.resize(count as usize, f32::NAN);
                        }
                        2 if step % 50 == 2 => {
                            gap = [0.0f32, 2.25, 6.5][next(3) as usize];
                            l.set_content(ListContentStyle {
                                row_gap: px(gap),
                                ..ListContentStyle::default()
                            });
                        }
                        _ => {
                            let i = next(l.count);
                            let size = sizes[next(5) as usize];
                            l.measured(i, size);
                            raw[i as usize] = size;
                        }
                    }
                    if step % 97 != 0 && step != 2_999 {
                        continue;
                    }
                    let tag = format!("{columns} columns, sizes {sizes:?}, step {step}");
                    let expected = brute_force_prefixes(&raw, l.estimated, columns, gap);
                    let total = expected.last().unwrap();
                    assert!((l.rows_total() - total).abs() < 1e-6, "{tag}: total");
                    for (r, &exp) in expected.iter().enumerate() {
                        let got = l.row_prefix(r as u32);
                        assert!(
                            (got - exp).abs() < 1e-6,
                            "{tag}: prefix({r}) {got} != {exp}"
                        );
                        for y in [exp - 0.125, exp, exp + 0.5] {
                            assert_eq!(
                                l.find_row(y),
                                brute_force_find(&expected, y),
                                "{tag}: find({y})"
                            );
                        }
                    }
                    // The index holds what a rebuild would, without taking
                    // the rebuilt one: it would hide what later steps leave.
                    let kept = l.sizes.row_deltas.clone();
                    l.rebuild_offsets();
                    let rebuilt = std::mem::replace(&mut l.sizes.row_deltas, kept);
                    let entries = |d: &SparseRowDeltas| -> Vec<(u32, f64)> {
                        d.blocks.iter().flat_map(|b| b.entries.clone()).collect()
                    };
                    assert_eq!(entries(&l.sizes.row_deltas), entries(&rebuilt), "{tag}");
                }
            }
        }
    }

    #[test]
    fn an_estimate_change_shifts_measured_rows_in_place() {
        let mut l = list(1_000, 40.0, 400.0);
        // In reverse, so blocks split: a rebuild would fill them differently.
        for i in (0..600).rev() {
            l.measured(i, if i % 2 == 0 { 30.0 } else { 52.0 });
        }
        let block_lens = |l: &ListState| -> Vec<usize> {
            let blocks = &l.sizes.row_deltas.blocks;
            blocks.iter().map(|b| b.entries.len()).collect()
        };
        let before = block_lens(&l);
        assert!(before.iter().any(|&n| n != DELTA_BLOCK_FILL));
        l.dirty = false;
        l.set_estimated(25.0);
        assert!(l.dirty);
        assert_eq!(block_lens(&l), before);
        let measured = 300.0 * 30.0 + 300.0 * 52.0;
        assert_eq!(l.row_prefix(600), measured);
        assert_eq!(l.row_prefix(1_000), measured + 400.0 * 25.0);
        assert_eq!(l.find_row(measured + 30.0), 601);
        // A rebuild is told apart from a shift by its blocks.
        l.rebuild_offsets();
        assert_ne!(block_lens(&l), before);
    }

    #[test]
    fn rows_measured_at_the_estimate_do_not_follow_the_next_one() {
        let mut l = list(200, 40.0, 400.0);
        for i in 0..100 {
            l.measured(i, 40.0);
        }
        // A list measured at its estimate stores nothing.
        assert_eq!(l.sizes.row_deltas.heap_bytes(), 0);
        l.set_estimated(25.0);
        assert_eq!(l.row_prefix(200), 100.0 * 40.0 + 100.0 * 25.0);
        // Back at their size, the rows' deltas are dropped, and come back.
        l.set_estimated(40.0);
        assert!(l.sizes.row_deltas.blocks.is_empty());
        assert_eq!(l.row_prefix(200), 200.0 * 40.0);
        l.set_estimated(64.0);
        assert_eq!(l.row_prefix(200), 100.0 * 40.0 + 100.0 * 64.0);
    }

    #[test]
    fn sparse_sizes_handles_one_million_rows_with_tiny_footprint() {
        const N: u32 = 1_000_000;
        let mut l = list(N, 50.0, 800.0);
        // Unmeasured 1M rows allocate zero bytes.
        assert_eq!(l.sizes.items.len(), 0);
        assert_eq!(l.sizes.row_deltas.heap_bytes(), 0);
        assert_eq!(l.row_prefix(N), N as f64 * 50.0);
        assert_eq!(l.find_row(25_000_000.0), 500_000);
        assert_eq!(l.find_row(1e12), N - 1);

        // Bind and measure ~45 cells in viewport + overscan.
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        for &(slot, idx) in &binds {
            l.add_slot_cell(CellSlot::Item(slot), 100 + slot);
            l.rendered(100 + slot, idx);
            l.measured(idx, 50.0 + (idx % 5) as f32 * 4.0);
        }
        assert!(l.sizes.items.len() <= 64);
        assert!(
            l.sizes.row_deltas.heap_bytes() < 4096,
            "sparse row_deltas heap bytes: {}",
            l.sizes.row_deltas.heap_bytes()
        );

        // Full-replace splice on 1M rows is O(1) clear.
        l.splice(0, N, N);
        assert_eq!(l.count, N);
        assert_eq!(l.sizes.items.len(), 0);
        assert!(l.sizes.row_deltas.blocks.is_empty());
        assert_eq!(l.row_prefix(N), N as f64 * 50.0);
    }

    #[test]
    fn small_step_scroll_reports_exact_cumulative_delta_and_displaces_reading_pin() {
        let mut l = list(100, 50.0, 400.0);
        l.offset = 100.0;

        // Consecutive 1 pt drag steps must advance self.offset and sum to 3 pt, not 6 pt.
        let mut total_delta = 0.0;
        for next in [101.0, 102.0, 103.0] {
            let (moved, delta) = l.reported_clamped(next, 0, None);
            assert!(moved, "1 pt step to {next} must advance offset");
            assert_eq!(delta, 1.0);
            assert_eq!(l.offset, next);
            total_delta += delta;
        }
        assert_eq!(total_delta, 3.0);

        // A 1 pt move also displaces an active reading pin.
        l.set_reading_pin(
            SourcePoint {
                id: "doc".into(),
                byte: 0,
            },
            120.0,
        );
        assert!(l.reading_point().is_some());
        let (moved, delta) = l.reported_clamped(104.0, 0, None);
        assert!(moved);
        assert_eq!(delta, 1.0);
        assert_eq!(l.offset, 104.0);
        assert!(
            l.reading_point().is_none(),
            "1 pt move must displace Pin::Reading"
        );

        // Settled end-follow jitter within PIN_SLACK at anchored_end stays quantized.
        let mut f = followed_list();
        let end = f.offset;
        let (moved, delta) = f.reported_clamped(end - 0.5, 0, None);
        assert!(!moved);
        assert_eq!(delta, 0.0);
        assert_eq!(f.offset, end);
    }
}

#[cfg(test)]
mod perf {
    use std::time::Instant;

    use super::*;

    /// `cargo test -p nsh-core --release bench_list_rebuild_offsets -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_list_rebuild_offsets() {
        use std::{hint::black_box, time::Duration};

        use crate::geometry::px;

        for rows in [0u32, 1, 8, 1024, 65_536] {
            for columns in [1, 3] {
                let mut l = ListState::new();
                l.estimated = 25.5;
                l.columns = columns;
                // Multi-column cases end with a partial row.
                l.count = rows * columns - u32::from(rows > 0 && columns > 1);
                let mut raw_sizes = Vec::with_capacity(l.count as usize);
                for i in 0..l.count {
                    if i % 11 == 0 {
                        raw_sizes.push(f32::NAN);
                    } else {
                        let s = (i % 113) as f32 * 0.25;
                        raw_sizes.push(s);
                        l.sizes.items.insert(i, s);
                    }
                }
                l.content.row_gap = px(2.25);
                l.content.column_gap = px(3.5);
                l.horizontal = columns > 1;
                let gap = if l.horizontal { 3.5 } else { 2.25 };
                let mut expected = vec![0.0];
                for items in raw_sizes.chunks(columns as usize) {
                    let mut height = 0.0f32;
                    for &size in items {
                        height = height.max(if size.is_nan() { 25.5 } else { size });
                    }
                    expected.push(expected.last().unwrap() + height as f64 + gap);
                }
                for _ in 0..32 {
                    black_box(&mut l).rebuild_offsets();
                }
                let iterations = (1_000_000 / rows.max(1)).clamp(32, 100_000);
                let mut samples = [Duration::ZERO; 7];
                for sample in &mut samples {
                    let start = Instant::now();
                    for _ in 0..iterations {
                        black_box(&mut l).rebuild_offsets();
                        black_box(&l.sizes.row_deltas);
                    }
                    *sample = start.elapsed() / iterations;
                }
                assert_eq!(l.row_count(), rows);
                for (row, expected) in expected.iter().enumerate() {
                    assert_eq!(l.row_prefix(row as u32), *expected, "row {row}");
                }
                assert!(l.dirty);
                samples.sort_unstable();
                eprintln!(
                    "list offsets {rows} rows {columns} columns: min / median {} / {} ns per rebuild",
                    samples[0].as_nanos(),
                    samples[3].as_nanos(),
                );
            }
        }
    }

    /// `cargo test -p nsh-core --release bench_list_set_estimated -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_list_set_estimated() {
        use std::{hint::black_box, time::Duration};

        // `some at it`: rows measured at the estimate, which have no delta.
        for (case, shift) in [("none at it", 0.125f32), ("some at it", 0.0)] {
            for rows in [1024u32, 65_536] {
                for columns in [1u32, 3] {
                    let mut l = ListState::new();
                    l.set_estimated(25.5);
                    l.set_columns(columns);
                    l.viewport = 800.0;
                    l.set_count(rows * columns);
                    for i in 0..l.count {
                        if i % 11 != 0 {
                            l.sizes.items.insert(i, (i % 113) as f32 * 0.25 + shift);
                        }
                    }
                    l.rebuild_offsets();
                    l.offset = l.content_len() / 2.0;
                    let estimates = [25.5f32, 26.5];
                    let iterations = (2_000_000 / rows).clamp(16, 100_000);
                    let mut samples = [Duration::ZERO; 7];
                    let mut n = 0usize;
                    for sample in &mut samples {
                        let start = Instant::now();
                        for _ in 0..iterations {
                            n += 1;
                            black_box(&mut l).set_estimated(estimates[n % 2]);
                        }
                        *sample = start.elapsed() / iterations;
                    }
                    samples.sort_unstable();
                    eprintln!(
                        "list set_estimated {rows} rows {columns} columns, {case}: \
                         min / median {} / {} ns",
                        samples[0].as_nanos(),
                        samples[3].as_nanos(),
                    );
                }
            }
        }
    }

    /// `cargo test -p nsh-core --release bench_list_offset_queries -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_list_offset_queries() {
        use std::hint::black_box;

        for (case, fixed) in [("measured", false), ("measured at the estimate", true)] {
            for columns in [1u32, 3] {
                let mut l = ListState::new();
                l.set_estimated(25.5);
                l.set_columns(columns);
                l.set_count(65_536 * columns);
                for i in 0..l.count {
                    if i % 11 != 0 {
                        let size = if fixed { 25.5 } else { (i % 113) as f32 * 0.25 };
                        l.sizes.items.insert(i, size);
                    }
                }
                l.rebuild_offsets();
                let rows = l.row_count();
                let total = l.rows_total();
                let mut samples = [0u128; 9];
                for sample in &mut samples {
                    let start = Instant::now();
                    let mut acc = 0.0f64;
                    for q in 0..1_000_000u32 {
                        let row = q.wrapping_mul(2_654_435_761) % rows;
                        acc += black_box(&l).row_prefix(row);
                        acc += black_box(&l).find_row(acc % total) as f64;
                    }
                    black_box(acc);
                    *sample = start.elapsed().as_nanos();
                }
                samples.sort_unstable();
                eprintln!(
                    "list offset queries 65536 rows {columns} columns, {case}: \
                     min / median {:.1} / {:.1} ns per prefix + find",
                    samples[0] as f64 / 1_000_000.0,
                    samples[4] as f64 / 1_000_000.0,
                );
            }
        }
    }

    /// `cargo test -p nsh-core --release perf -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn list_costs() {
        let n = 100_000u32;
        let mut l = ListState::new();
        l.set_estimated(40.0);
        l.viewport = 800.0;
        // Append one row at a time (a log / chat feed).
        let t = Instant::now();
        for c in 1..=n {
            l.set_count(c);
        }
        eprintln!("append 1-by-1 to {n}: {:?}", t.elapsed());
        let t = Instant::now();
        for c in 0..20_000u32 {
            l.splice(l.count, 0, 1);
            let _ = c;
        }
        eprintln!("splice-append 20k: {:?}", t.elapsed());
        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        for (slot, i) in binds.drain(..) {
            l.rendered(slot, i);
        }
        let t = Instant::now();
        let frames = 20_000;
        for f in 0..frames {
            l.offset = (f as f32) * 7.0;
            l.update_window(&mut binds, None);
            for (slot, i) in binds.drain(..) {
                l.rendered(slot, i);
                l.measured(i, 44.0);
            }
        }
        eprintln!("scroll frame avg: {:?}", t.elapsed() / frames);
    }

    /// `cargo test -p nsh-core --release bench_list_1m_sort_and_offsets -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_list_1m_sort_and_offsets() {
        use std::{hint::black_box, rc::Rc};

        const N: u32 = 1_000_000;
        let t0 = Instant::now();
        let mut l = ListState::new();
        l.set_estimated(44.0);
        l.viewport = 900.0;
        l.set_count(N);
        let set_count_time = t0.elapsed();

        let mut binds = Vec::new();
        l.update_window(&mut binds, None);
        for &(slot, idx) in &binds {
            l.add_slot_cell(CellSlot::Item(slot), 100 + slot);
            l.rendered(100 + slot, idx);
            l.measured(idx, 44.0 + (idx % 7) as f32 * 3.0);
        }
        let measured_count = l.sizes.items.len();
        let row_deltas_bytes = l.sizes.row_deltas.heap_bytes();

        let old_keys: Rc<[u64]> = (0..N as u64).collect::<Vec<_>>().into();
        let new_keys: Rc<[u64]> = (0..N as u64).rev().collect::<Vec<_>>().into();
        let diff = ListDiff::of_keys(old_keys, new_keys).unwrap();
        let live_olds: Vec<u32> = l.slots.iter().filter_map(|s| s.index).collect();

        // Simulate `move_rows` + `ListState::reorder` sharing the lazy diff cache.
        let t_move = Instant::now();
        let moved = black_box(diff.new_indices_of(&live_olds));
        let move_rows_time = t_move.elapsed();
        assert_eq!(moved.len(), live_olds.len());

        let t_reorder = Instant::now();
        l.reorder(&diff);
        let reorder_time = t_reorder.elapsed();
        assert!(diff.is_lazy(), "1M reorder must stay lazy");

        let t_queries = Instant::now();
        let mut acc = 0.0f64;
        for q in 0..100_000u32 {
            let row = (q * 10) % N;
            acc += l.row_prefix(row);
            acc += l.find_row((q as f64) * 440.0) as f64;
        }
        let queries_time = t_queries.elapsed();
        black_box(acc);

        eprintln!(
            "1M list: set_count={set_count_time:?}, measured={measured_count}, \
             row_deltas_heap={row_deltas_bytes} B, move_rows={move_rows_time:?}, \
             reorder(cached)={reorder_time:?}, 100k offset+find={queries_time:?}"
        );
    }
}
