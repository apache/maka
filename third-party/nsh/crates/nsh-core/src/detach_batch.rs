//! Ordered per-parent batching for consecutive view removals.
//!
//! During a bulk unmount (for example clearing a list of thousands of rows),
//! a [`MountBatch`](crate::MountBatch) delivers consecutive
//! [`MountItem::Remove`] and [`MountItem::Delete`] items. Detaching each child
//! one by one turns child-list compaction and ancestor/root invalidation into
//! $O(N^2)$ work.
//!
//! [`DetachBatch`] centralizes the shared batching order, per-parent grouping,
//! and flush barrier rules so platform backends (Windows, GPUI, TUI) keep only
//! their own view-tree side effects (damage rects, animations, focus, modals,
//! navigation) while sharing one tested scheduler.

use std::hash::Hash;

use rustc_hash::FxHashMap;

use crate::{MountItem, ViewKind};

/// Whether a [`MountItem`] is a view removal (`Remove` or `Delete`) that may
/// coalesce with neighboring removals in a [`DetachBatch`].
#[inline]
pub fn is_removal(item: &MountItem) -> bool {
    matches!(item, MountItem::Remove { .. } | MountItem::Delete { .. })
}

/// Whether detaching a view of `child_kind` from a parent of `parent_kind`
/// must flush all queued removals and run immediately so navigation, modal, or
/// header handlers observe up-to-date sibling order.
#[inline]
pub fn requires_immediate_detach(child_kind: ViewKind, parent_kind: Option<ViewKind>) -> bool {
    matches!(child_kind, ViewKind::Modal | ViewKind::HeaderItem)
        || parent_kind == Some(ViewKind::Stack)
}

/// Outcome of [`DetachBatch::schedule_detach`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DetachAction {
    /// The child was queued under its parent for bulk removal.
    Queued,
    /// The child has no parent to detach from.
    Detached,
    /// All pending removals were flushed; the caller must detach this view
    /// immediately (for example `Modal`, `HeaderItem`, or a `Stack` child).
    Immediate,
}

/// Queues consecutive child removals grouped by parent in deterministic parent
/// insertion order, flushing each parent in one $O(N + K)$ pass.
///
/// `K` identifies a parent (for example a pointer identity or [`NodeId`](crate::NodeId)),
/// `P` is the parent handle passed to the backend flush callback (or `()` when
/// the backend looks up the parent by `K`), and `C` is each removed child.
#[derive(Debug)]
pub struct DetachBatch<K, P, C> {
    groups: FxHashMap<K, (u64, P, Vec<C>)>,
    /// Parent insertion order tagged with a monotonic sequence number so
    /// flushing or discarding a parent and re-queueing it later in the same
    /// batch preserves the new insertion order in $O(1)$.
    order: Vec<(K, u64)>,
    next_seq: u64,
}

impl<K, P, C> Default for DetachBatch<K, P, C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K, P, C> DetachBatch<K, P, C> {
    /// An empty batch with no allocations.
    pub fn new() -> Self {
        Self {
            groups: FxHashMap::default(),
            order: Vec::new(),
            next_seq: 0,
        }
    }

    /// Whether no removals are currently queued.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }
}

impl<K: Copy + Eq + Hash, P, C> DetachBatch<K, P, C> {
    /// Whether `parent_key` currently has queued child removals.
    #[inline]
    pub fn contains_parent(&self, parent_key: &K) -> bool {
        self.groups.contains_key(parent_key)
    }

    /// Queues `child` for removal from `parent_key`, calling `parent` only when
    /// `parent_key` is not already present in the batch.
    pub fn push(&mut self, parent_key: K, parent: impl FnOnce() -> P, child: C) {
        if let Some((_, _, children)) = self.groups.get_mut(&parent_key) {
            children.push(child);
        } else {
            let seq = self.next_seq;
            self.next_seq = self.next_seq.wrapping_add(1);
            self.order.push((parent_key, seq));
            self.groups.insert(parent_key, (seq, parent(), vec![child]));
        }
    }

    /// Flushes queued child removals for `parent_key`, if any.
    pub fn flush_parent(&mut self, parent_key: &K, f: impl FnOnce(K, P, Vec<C>)) {
        if let Some((_, parent, children)) = self.groups.remove(parent_key) {
            if self.groups.is_empty() {
                self.order.clear();
            }
            f(*parent_key, parent, children);
        }
    }

    /// Drops queued child removals for `parent_key` without flushing them
    /// (for example when `parent_key` itself is deleted in an ID-table tree).
    pub fn discard_parent(&mut self, parent_key: &K) {
        self.groups.remove(parent_key);
        if self.groups.is_empty() {
            self.order.clear();
        }
    }

    /// Flushes all queued removals in parent insertion order.
    pub fn flush(&mut self, mut f: impl FnMut(K, P, Vec<C>)) {
        if self.groups.is_empty() {
            self.order.clear();
            return;
        }
        for (key, seq) in self.order.drain(..) {
            if self.groups.get(&key).is_some_and(|(s, _, _)| *s == seq)
                && let Some((_, parent, children)) = self.groups.remove(&key)
            {
                f(key, parent, children);
            }
        }
        self.groups.clear();
    }

    /// Flushes all queued removals when `item` is not a removal
    /// ([`is_removal`]).
    #[inline]
    pub fn flush_before(&mut self, item: &MountItem, f: impl FnMut(K, P, Vec<C>)) {
        if !is_removal(item) {
            self.flush(f);
        }
    }

    /// Schedules detaching `child` (`child_key`, `child_kind`) under the shared
    /// ordering and barrier rules:
    ///
    /// 1. If `child_key` itself has queued child removals, flushes `child_key`
    ///    first so descendants detach before their parent leaves the tree.
    /// 2. If `child_kind` requires an immediate detach (`Modal`, `HeaderItem`),
    ///    flushes all queued removals and returns [`DetachAction::Immediate`].
    /// 3. Resolves `parent()`. If `None`, returns [`DetachAction::Detached`].
    /// 4. If the parent requires an immediate detach (`Stack`), flushes all
    ///    queued removals and returns [`DetachAction::Immediate`].
    /// 5. Otherwise queues `(parent_key, parent, child)` and returns
    ///    [`DetachAction::Queued`].
    pub fn schedule_detach(
        &mut self,
        child_key: K,
        child_kind: ViewKind,
        parent: impl FnOnce() -> Option<(K, ViewKind, P)>,
        child: C,
        mut flush_one: impl FnMut(K, P, Vec<C>),
    ) -> DetachAction {
        if self.contains_parent(&child_key) {
            self.flush_parent(&child_key, &mut flush_one);
        }
        if requires_immediate_detach(child_kind, None) {
            self.flush(flush_one);
            return DetachAction::Immediate;
        }
        let Some((parent_key, parent_kind, parent_val)) = parent() else {
            return DetachAction::Detached;
        };
        if requires_immediate_detach(child_kind, Some(parent_kind)) {
            self.flush(flush_one);
            return DetachAction::Immediate;
        }
        self.push(parent_key, || parent_val, child);
        DetachAction::Queued
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_by_parent_and_flushes_in_insertion_order() {
        let mut batch: DetachBatch<usize, &'static str, u32> = DetachBatch::new();
        batch.push(2, || "B", 20);
        batch.push(1, || "A", 10);
        batch.push(2, || unreachable!("parent already present"), 21);
        batch.push(3, || "C", 30);
        batch.push(1, || unreachable!("parent already present"), 11);

        let mut flushed = Vec::new();
        batch.flush(|k, p, kids| flushed.push((k, p, kids)));
        assert_eq!(
            flushed,
            vec![
                (2, "B", vec![20, 21]),
                (1, "A", vec![10, 11]),
                (3, "C", vec![30])
            ]
        );
        assert!(batch.is_empty());
    }

    #[test]
    fn re_queue_after_partial_flush_or_discard_uses_new_order() {
        let mut batch: DetachBatch<usize, (), u32> = DetachBatch::new();
        batch.push(1, || (), 10);
        batch.push(2, || (), 20);
        batch.push(3, || (), 30);

        let mut flushed = Vec::new();
        batch.flush_parent(&1, |k, (), kids| flushed.push((k, kids)));
        assert_eq!(flushed, vec![(1, vec![10])]);

        batch.discard_parent(&2);
        batch.push(1, || (), 11);
        batch.push(2, || (), 21);

        flushed.clear();
        batch.flush(|k, (), kids| flushed.push((k, kids)));
        assert_eq!(flushed, vec![(3, vec![30]), (1, vec![11]), (2, vec![21])]);
    }

    #[test]
    fn schedule_detach_flushes_descendants_before_parent_and_respects_barriers() {
        let mut batch: DetachBatch<usize, usize, usize> = DetachBatch::new();
        let mut log = Vec::new();
        fn record(log: &mut Vec<(usize, Vec<usize>)>) -> impl FnMut(usize, usize, Vec<usize>) + '_ {
            move |k, p, kids| {
                assert_eq!(k, p);
                log.push((k, kids));
            }
        }

        // Queue two children under parent 10.
        assert_eq!(
            batch.schedule_detach(
                100,
                ViewKind::View,
                || Some((10, ViewKind::View, 10)),
                100,
                record(&mut log),
            ),
            DetachAction::Queued
        );
        assert_eq!(
            batch.schedule_detach(
                101,
                ViewKind::View,
                || Some((10, ViewKind::View, 10)),
                101,
                record(&mut log),
            ),
            DetachAction::Queued
        );
        assert!(log.is_empty());

        // Detaching parent 10 flushes its queued children first, then queues 10 under root 1.
        assert_eq!(
            batch.schedule_detach(
                10,
                ViewKind::View,
                || Some((1, ViewKind::View, 1)),
                10,
                record(&mut log),
            ),
            DetachAction::Queued
        );
        assert_eq!(log, vec![(10, vec![100, 101])]);

        // Detaching a Modal flushes all pending removals before returning Immediate.
        assert_eq!(
            batch.schedule_detach(
                200,
                ViewKind::Modal,
                || unreachable!("Modal returns before querying parent"),
                200,
                record(&mut log),
            ),
            DetachAction::Immediate
        );
        assert_eq!(log, vec![(10, vec![100, 101]), (1, vec![10])]);
        assert!(batch.is_empty());

        // Queue under parent 20, then detach a Stack child -> flushes parent 20 first.
        assert_eq!(
            batch.schedule_detach(
                201,
                ViewKind::View,
                || Some((20, ViewKind::View, 20)),
                201,
                record(&mut log),
            ),
            DetachAction::Queued
        );
        assert_eq!(
            batch.schedule_detach(
                202,
                ViewKind::Screen,
                || Some((30, ViewKind::Stack, 30)),
                202,
                record(&mut log),
            ),
            DetachAction::Immediate
        );
        assert_eq!(
            log,
            vec![(10, vec![100, 101]), (1, vec![10]), (20, vec![201])]
        );
        assert!(batch.is_empty());

        // Detached child (no parent) returns Detached without touching the queue.
        assert_eq!(
            batch.schedule_detach(300, ViewKind::View, || None, 300, record(&mut log)),
            DetachAction::Detached
        );
    }

    #[test]
    fn flush_before_only_flushes_on_non_removal_items() {
        let mut batch: DetachBatch<usize, (), u32> = DetachBatch::new();
        batch.push(1, || (), 10);

        let mut flushed = Vec::new();
        batch.flush_before(&MountItem::Remove { id: 11 }, |k, (), kids| {
            flushed.push((k, kids))
        });
        batch.flush_before(&MountItem::Delete { id: 12 }, |k, (), kids| {
            flushed.push((k, kids))
        });
        assert!(flushed.is_empty());
        assert!(!batch.is_empty());

        batch.flush_before(
            &MountItem::Create {
                id: 13,
                kind: ViewKind::View,
            },
            |k, (), kids| flushed.push((k, kids)),
        );
        assert_eq!(flushed, vec![(1, vec![10])]);
        assert!(batch.is_empty());
    }
}
