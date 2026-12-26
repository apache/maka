//! Native order, ranked children and restacking.

use super::*;

impl<M: TextEngine> Core<M> {
    pub(super) fn is_ancestor(&self, ancestor: Key, mut key: Key) -> bool {
        while key != NO_KEY {
            if key == ancestor {
                return true;
            }
            key = self.nodes[key as usize].parent;
        }
        false
    }

    /// The native sibling `child` goes below: native views are stacked by
    /// `zIndex`, then in tree order. A list in its parent's viewport keeps
    /// its sticky cells on top.
    pub(super) fn native_before(&mut self, parent: Key, child: Key) -> Option<NodeId> {
        self.flush_detached_node(parent);
        let (pos, looked) = position_from_ends(&self.nodes[parent as usize].children, &child)?;
        self.placing(looked);
        self.native_before_at(parent, child, pos)
    }

    /// [`Self::native_before`] for `child` at `pos` among its siblings.
    /// When none of them is stacked apart, the next made sibling.
    ///
    /// A view in its parent never goes below a sibling the platform places
    /// elsewhere (a screen, a modal, a header item, an input accessory):
    /// that sibling is not among the parent's native subviews, so the
    /// platform would add the view on top of the others instead.
    pub(super) fn native_before_at(
        &mut self,
        parent: Key,
        child: Key,
        pos: usize,
    ) -> Option<NodeId> {
        self.native_before_at_hint(parent, child, pos, None)
    }

    /// [`Self::native_before_at`], optionally reusing a monotonically advancing
    /// cursor `next_anchor` across a forward walk of `parent`'s children (as in
    /// culling): `*slot` caches the next anchored rank-0 sibling index past
    /// `pos` (or `None` when none remains), keeping the walk O(N) even when an
    /// already-created sibling sits far ahead.
    pub(super) fn native_before_at_hint(
        &mut self,
        parent: Key,
        child: Key,
        pos: usize,
        next_anchor: Option<&mut Option<Option<usize>>>,
    ) -> Option<NodeId> {
        self.flush_detached_node(parent);
        // Paced cells can mount after the list has already raised its headers.
        if let Some(list) = &self.nodes[parent as usize].list
            && list.parent
            && !list.sent_sticky.is_empty()
        {
            return self.below_sticky(parent, child);
        }
        let z = self.nodes[child as usize].stack_rank();
        let in_parent = !self.nodes[child as usize].kind.is_root();
        let anchors = |n: &Node| {
            n.created
                && n.layout.is_some()
                && !n.is_overlay()
                && !(n.kind.is_root() && (in_parent || n.root.as_ref().is_some_and(|r| r.held)))
        };

        if z == (0, false) {
            let limit = {
                let p = &self.nodes[parent as usize];
                (p.created_end as usize).min(p.children.len())
            };
            if pos + 1 < limit {
                let children = &self.nodes[parent as usize].children;
                if in_parent && let Some(slot) = next_anchor {
                    match *slot {
                        Some(None) => {}
                        Some(Some(j)) if j > pos && j < children.len() => {
                            let n = &self.nodes[children[j] as usize];
                            if n.stack_rank() == (0, false) && anchors(n) {
                                return Some(n.id);
                            }
                            let found = children[pos + 1..limit].iter().enumerate().find_map(
                                |(off, &c)| {
                                    self.placing(1);
                                    let n = &self.nodes[c as usize];
                                    (n.stack_rank() == (0, false) && anchors(n))
                                        .then_some((pos + 1 + off, n.id))
                                },
                            );
                            *slot = Some(found.map(|(idx, _)| idx));
                            if let Some((_, id)) = found {
                                return Some(id);
                            }
                        }
                        _ => {
                            let found = children[pos + 1..limit].iter().enumerate().find_map(
                                |(off, &c)| {
                                    self.placing(1);
                                    let n = &self.nodes[c as usize];
                                    (n.stack_rank() == (0, false) && anchors(n))
                                        .then_some((pos + 1 + off, n.id))
                                },
                            );
                            *slot = Some(found.map(|(idx, _)| idx));
                            if let Some((_, id)) = found {
                                return Some(id);
                            }
                        }
                    }
                } else {
                    let next = children[pos + 1..limit].iter().find_map(|&c| {
                        self.placing(1);
                        let n = &self.nodes[c as usize];
                        (n.stack_rank() == (0, false) && anchors(n)).then_some(n.id)
                    });
                    if let Some(id) = next {
                        return Some(id);
                    }
                }
            }
            if self.nodes[parent as usize].has_ranked_children()
                && let Some(id) =
                    self.first_ranked_in_range(parent, child, (0, false), false, None, in_parent)
            {
                return Some(id);
            }
            return if !self.overlay_state.shown_overlays.is_empty() {
                self.first_overlay_in(parent)
            } else {
                None
            };
        }

        if z > (0, false) {
            if let Some(id) = self.first_ranked_in_range(parent, child, z, true, None, in_parent) {
                return Some(id);
            }
            return if !self.overlay_state.shown_overlays.is_empty() {
                self.first_overlay_in(parent)
            } else {
                None
            };
        }

        // Negative stack rank: first negative ranked sibling above `(z, pos)`,
        // else first rank-0 sibling from index 0, else earliest positive ranked sibling.
        if let Some(id) =
            self.first_ranked_in_range(parent, child, z, true, Some((0, false)), in_parent)
        {
            return Some(id);
        }
        let limit = {
            let p = &self.nodes[parent as usize];
            (p.created_end as usize).min(p.children.len())
        };
        if limit > 0 {
            let children = &self.nodes[parent as usize].children;
            if let Some(id) = children[..limit].iter().find_map(|&c| {
                self.placing(1);
                let n = &self.nodes[c as usize];
                (c != child && n.stack_rank() == (0, false) && anchors(n)).then_some(n.id)
            }) {
                return Some(id);
            }
        }
        if let Some(id) =
            self.first_ranked_in_range(parent, child, (0, false), false, None, in_parent)
        {
            return Some(id);
        }
        // Below the overlays shown in it, when it is a root view.
        if !self.overlay_state.shown_overlays.is_empty() {
            self.first_overlay_in(parent)
        } else {
            None
        }
    }

    /// Finds the earliest anchored sibling in `parent`'s `ranked_children`
    /// with minimal `stack_rank()` above `min_rank` (and strictly below
    /// `max_rank` when given). When `include_equal_after_child` is true, ties
    /// with `min_rank` that follow `child` in sibling order also qualify.
    pub(super) fn first_ranked_in_range(
        &mut self,
        parent: Key,
        child: Key,
        min_rank: (i32, bool),
        include_equal_after_child: bool,
        max_rank: Option<(i32, bool)>,
        in_parent: bool,
    ) -> Option<NodeId> {
        if !self.nodes[parent as usize].has_ranked_children() {
            return None;
        }
        let anchors = |n: &Node| {
            n.created
                && n.layout.is_some()
                && !n.is_overlay()
                && !(n.kind.is_root() && (in_parent || n.root.as_ref().is_some_and(|r| r.held)))
        };
        if include_equal_after_child {
            if !self.nodes[parent as usize].rare().ranked_ordered {
                self.ensure_ranked_order(parent);
            }
            let ranked = self.nodes[parent as usize].ranked_children();
            self.placing(ranked.len());
            let mut seen_child = false;
            let mut best: Option<((i32, bool), NodeId)> = None;
            for &c in ranked {
                if c == child {
                    seen_child = true;
                    continue;
                }
                let n = &self.nodes[c as usize];
                if !anchors(n) {
                    continue;
                }
                let rank = n.stack_rank();
                if max_rank.is_some_and(|hi| rank >= hi) {
                    continue;
                }
                if (rank > min_rank || (rank == min_rank && seen_child))
                    && best.is_none_or(|(b, _)| rank < b)
                {
                    best = Some((rank, n.id));
                }
            }
            debug_assert!(
                seen_child || self.nodes[child as usize].stack_rank() == (0, false),
                "ranked child missing from parent.ranked_children"
            );
            return best.map(|(_, id)| id);
        }

        let ordered = self.nodes[parent as usize].rare().ranked_ordered;
        let ranked = self.nodes[parent as usize].ranked_children();
        self.placing(ranked.len());
        let mut best: Option<((i32, bool), NodeId)> = None;
        let mut tied = false;
        for &c in ranked {
            if c == child {
                continue;
            }
            let n = &self.nodes[c as usize];
            if !anchors(n) {
                continue;
            }
            let rank = n.stack_rank();
            if rank <= min_rank || max_rank.is_some_and(|hi| rank >= hi) {
                continue;
            }
            match best {
                None => {
                    best = Some((rank, n.id));
                    tied = false;
                }
                Some((b, _)) if rank < b => {
                    best = Some((rank, n.id));
                    tied = false;
                }
                Some((b, _)) if rank == b => {
                    tied = true;
                }
                _ => {}
            }
        }
        let (best_rank, best_id) = best?;
        if ordered || !tied {
            return Some(best_id);
        }
        self.ensure_ranked_order(parent);
        let ranked = self.nodes[parent as usize].ranked_children();
        for &c in ranked {
            if c == child {
                continue;
            }
            let n = &self.nodes[c as usize];
            if anchors(n) && n.stack_rank() == best_rank {
                return Some(n.id);
            }
        }
        None
    }

    /// Rebuilds `parent`'s `ranked_children` in sibling order in one linear
    /// pass over `parent.children`.
    pub(super) fn ensure_ranked_order(&mut self, parent: Key) {
        let len = self.nodes[parent as usize].children.len();
        self.placing(len);
        let cap = self.nodes[parent as usize].ranked_children().len();
        let mut ordered = Vec::with_capacity(cap);
        for &c in &self.nodes[parent as usize].children {
            if self.nodes[c as usize].stack_rank() != (0, false) {
                ordered.push(c);
            }
        }
        let rare = self.nodes[parent as usize].rare_mut();
        rare.ranked_children = ordered;
        rare.ranked_ordered = true;
    }

    /// Updates `parent.created_end` after `child` at `pos` becomes created.
    pub(super) fn note_created_child(&mut self, parent: Key, child: Key, pos: usize) {
        let c = &self.nodes[child as usize];
        if c.created && c.stack_rank() == (0, false) {
            let p = &mut self.nodes[parent as usize];
            p.created_end = p.created_end.max(pos as u32 + 1);
        }
    }

    /// Keeps `key`'s parent's [`Rare::ranked_children`] in sync with `key`'s
    /// current [`Node::stack_rank`].
    pub(super) fn sync_rank(&mut self, key: Key, hint_pos: Option<usize>) {
        self.hit_epoch += 1;
        let node = &self.nodes[key as usize];
        let parent = node.parent;
        if parent == NO_KEY {
            return;
        }
        let ranked = node.stack_rank() != (0, false);
        let created = node.created;
        if self.track_tree_order
            && !self.z_restacked
            && node.z_index != 0
            && !shared::is_lifted(node.z_index)
            && !node.decoration
        {
            // From now on the native order may differ from the tree's.
            self.z_restacked = true;
            self.tree_order_changed = true;
        }
        if ranked {
            let children_len = self.nodes[parent as usize].children.len();
            let at_tail = hint_pos.is_some_and(|p| p + 1 == children_len)
                || self.nodes[parent as usize].children.last() == Some(&key);
            let at_head = hint_pos == Some(0);
            let rare = self.nodes[parent as usize].rare_mut();
            if rare.ranked_children.contains(&key) {
                return;
            }
            if rare.ranked_children.is_empty() {
                rare.ranked_children.push(key);
                rare.ranked_ordered = true;
            } else if at_tail {
                rare.ranked_children.push(key);
            } else if at_head && rare.ranked_children.len() <= 32 {
                rare.ranked_children.insert(0, key);
            } else {
                rare.ranked_children.push(key);
                rare.ranked_ordered = false;
            }
        } else {
            self.remove_ranked_child(parent, key);
            if created {
                let p = &mut self.nodes[parent as usize];
                p.created_end = match hint_pos {
                    Some(pos) => p.created_end.max(pos as u32 + 1),
                    None => p.children.len() as u32,
                };
            }
        }
    }

    /// Removes `child` from `parent`'s [`Rare::ranked_children`] if present.
    pub(super) fn remove_ranked_child(&mut self, parent: Key, child: Key) {
        let Some(rare) = self.nodes[parent as usize].rare.as_deref_mut() else {
            return;
        };
        if rare.ranked_children.is_empty() {
            return;
        }
        self.hit_epoch += 1;
        let Some(rare) = self.nodes[parent as usize].rare.as_deref_mut() else {
            return;
        };
        if rare.ranked_children.last() == Some(&child) {
            rare.ranked_children.pop();
        } else if let Some(i) = rare.ranked_children.iter().position(|&c| c == child) {
            if rare.ranked_children.len() <= 64 {
                rare.ranked_children.remove(i);
            } else {
                rare.ranked_children.swap_remove(i);
                rare.ranked_ordered = false;
            }
        }
        if rare.ranked_children.is_empty() {
            rare.ranked_ordered = true;
        }
    }

    /// `key`'s `zIndex` changed: moves its native view among its siblings.
    pub(super) fn restack(&mut self, key: Key) {
        self.sync_rank(key, None);
        let node = &self.nodes[key as usize];
        let (parent, id) = (node.parent, node.id);
        if parent == NO_KEY
            || !node.created
            || node.layout.is_none()
            || node.inline
            || node.is_overlay()
        {
            return;
        }
        let p = &self.nodes[parent as usize];
        if !p.created || p.list.is_some() {
            return;
        }
        let parent_id = p.id;
        let before = self.native_before(parent, key);
        // Paint order changes, the tree's does not: a backend that takes Tab
        // in its native order needs the tree's again to correct it (#6276).
        self.tree_order_changed |= self.track_tree_order;
        self.mount.push(MountItem::Insert {
            parent: parent_id,
            child: id,
            before,
        });
    }

    /// `allowFontScaling` / `maxFontSizeMultiplier` changed on `key`.
    pub(super) fn font_settings_changed(&mut self, key: Key) {
        match self.nodes[key as usize].kind {
            Kind::Text => {
                self.mark_text_block(key);
                self.font_sized_changed(key);
            }
            Kind::Input => {
                self.measure_input(key);
                self.mark(key, dirty::INPUT);
            }
            _ => {}
        }
    }

    /// Where the child at `pos` among `parent`'s children goes among the
    /// children of `parent`'s layout node: before the layout node of the
    /// next sibling that has one (the layout node's children are those
    /// siblings', in order), or after them all. Looks at the siblings next
    /// to it and at the layout children near `pos`, not at every sibling
    /// before it: views inserted before the one after a list's rows, or
    /// before the first of a chat's messages, look at a few of them each.
    pub(super) fn layout_index_at(&self, parent: Key, pos: usize) -> u32 {
        let node = &self.nodes[parent as usize];
        let layout = node.layout.expect("block parent has layout");
        let next = node.children[pos + 1..]
            .iter()
            .inspect(|_| self.placing(1))
            .find_map(|&c| {
                let c = &self.nodes[c as usize];
                c.layout.filter(|_| !c.is_layout_root())
            });
        let index = match next {
            // As many layout children are before it as siblings with one
            // are: at most `pos`, fewer by those without one.
            Some(next) => match position_near(self.layout.children(layout), &next, pos) {
                Some((index, looked)) => {
                    self.placing(looked);
                    index
                }
                None => {
                    debug_assert!(false, "a sibling's layout node is its parent's child");
                    self.render_index(parent, pos) as usize
                }
            },
            None => self.layout.children_len(layout),
        };
        debug_assert!(
            pos + 1 != node.children.len() || index as u32 == self.rendering_before(parent, pos),
            "the layout node's children are its rendering children"
        );
        index as u32
    }

    /// The rendering siblings before `pos` among `parent`'s children,
    /// counted: what [`Self::layout_index_at`] finds without counting them.
    /// Looks at each of them ([`Components::placing_work`]).
    pub(super) fn render_index(&self, parent: Key, pos: usize) -> u32 {
        self.placing(pos);
        self.rendering_before(parent, pos)
    }

    /// [`Self::render_index`] uncounted, for the check of debug builds.
    pub(super) fn rendering_before(&self, parent: Key, pos: usize) -> u32 {
        self.nodes[parent as usize].children[..pos]
            .iter()
            .map(|&c| &self.nodes[c as usize])
            .filter(|c| c.layout.is_some() && !c.is_layout_root())
            .count() as u32
    }
}
