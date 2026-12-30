//! List content sizes and list updates.

use super::*;

pub(super) struct CellGeometry {
    index: u32,
    cell: Key,
    size: taffy::Size<f32>,
    main_at: f32,
}

impl<M: TextEngine> Core<M> {
    /// Records list `key`'s laid-out content `size` and queues an
    /// `onContentSizeChange` check when a listener is attached.
    pub(super) fn note_list_content_size(&mut self, key: Key, size: Size<Points>) {
        if size.width.0.is_nan() || size.height.0.is_nan() {
            return;
        }
        let node = &mut self.nodes[key as usize];
        let Some(list) = node.list.as_mut() else {
            return;
        };
        if list.content_size == Some(size) {
            return;
        }
        list.content_size = Some(size);
        if node.events.contains(EventKind::ContentSizeChange) {
            let id = node.id;
            if !self.list_content_changed.contains(&id) {
                self.list_content_changed.push(id);
            }
        }
    }

    /// Whether list `key` (`id`) or a nested `viewport="parent"` list whose
    /// spacer contributes to `key`'s layout still has visible cells waiting
    /// for JS binds (`self.list_binds`) or JS render-slot holders
    /// (`self.awaiting_renders`) before their real heights can be measured.
    pub(super) fn list_has_pending_rows(&self, key: Key, id: NodeId) -> bool {
        let affects = |list_key: Key| -> bool {
            if list_key == key {
                return true;
            }
            if !self.nodes[list_key as usize]
                .list
                .as_ref()
                .is_some_and(|l| l.parent)
            {
                return false;
            }
            let mut cur = self.nodes[list_key as usize].parent;
            while cur != NO_KEY {
                if cur == key {
                    return true;
                }
                let node = &self.nodes[cur as usize];
                if node.kind == Kind::Scroll
                    || node.list.as_ref().is_some_and(|l| !l.parent)
                    || node.kind.is_root()
                {
                    return false;
                }
                cur = node.parent;
            }
            false
        };
        self.list_binds
            .iter()
            .any(|b| b.list == id || self.key(b.list).is_ok_and(affects))
            || self.awaiting_renders.iter().any(|&cell| {
                let parent = self.nodes[cell as usize].parent;
                parent != NO_KEY && affects(parent)
            })
    }

    /// Emits at most one `onContentSizeChange` per list whose laid-out content
    /// size changed in this commit. Lists with immediate cell binds
    /// (`self.list_binds`) or unfilled render-slot cells
    /// (`self.awaiting_renders`) wait for the round that measures those rows
    /// instead of reporting transient estimates.
    pub(super) fn flush_list_content_sizes(&mut self) {
        if self.list_content_changed.is_empty() {
            return;
        }
        let mut pending = std::mem::take(&mut self.list_content_changed);
        let mut write = 0;
        for read in 0..pending.len() {
            let id = pending[read];
            let Ok(key) = self.key(id) else {
                continue;
            };
            let node = &self.nodes[key as usize];
            if !node.events.contains(EventKind::ContentSizeChange) || node.list.is_none() {
                continue;
            }
            if self.list_has_pending_rows(key, id) {
                pending[write] = id;
                write += 1;
                continue;
            }
            let Some(size) = node.list.as_ref().and_then(|l| l.content_size) else {
                continue;
            };
            let list = self.nodes[key as usize].list.as_mut().expect("list state");
            if list.reported_content_size == Some(size) {
                continue;
            }
            list.reported_content_size = Some(size);
            self.events.push(crate::element::JsEvent::Event(
                id,
                EventKind::ContentSizeChange,
                EventPayload::Map(vec![
                    ("width", PayloadValue::Number(size.width.0 as f64)),
                    ("height", PayloadValue::Number(size.height.0 as f64)),
                ]),
            ));
        }
        pending.truncate(write);
        self.list_content_changed = pending;
    }

    pub(super) fn set_scroll_content(&mut self, key: Key, size: Size<Points>) {
        let node = &mut self.nodes[key as usize];
        let (id, rtl, kind, viewport) = (node.id, node.rtl, node.kind, node.frame.size.width.0);
        if let Some(scroll) = node.scroll.as_mut()
            && scroll.content != Some(size)
        {
            self.outer_geometry_changed |= !scroll.dependents.is_empty();
            let old = scroll.content.replace(size);
            // Items are only inserted before it since (a `ScrollBy`, the
            // layout animation), so it is at its index or later.
            let batch = self.batches;
            let queued = scroll
                .content_item
                .filter(|&(b, _)| b == batch)
                .and_then(|(_, i)| {
                    let at = self.mount.get(i..)?.iter().position(
                        |m| matches!(m, MountItem::ScrollContent { id: queued, .. } if *queued == id),
                    )?;
                    Some(i + at)
                });
            // A shrink after a scroll must keep the earlier extent until
            // that scroll has applied. Growth can replace the extent once.
            let shrunk = old.is_some_and(|old| {
                if scroll.horizontal {
                    size.width < old.width
                } else {
                    size.height < old.height
                }
            });
            let keep_earlier = shrunk
                && queued.is_some_and(|j| {
                    self.mount[j + 1..].iter().any(|item| match item {
                        MountItem::ScrollBy {
                            id: scrolled,
                            dx,
                            dy,
                        } => *scrolled == id && (dx.0 != 0.0 || dy.0 != 0.0),
                        MountItem::Command {
                            id: scrolled,
                            command: Command::ScrollTo { .. },
                        } => *scrolled == id,
                        _ => false,
                    })
                });
            let content_at = queued.filter(|_| !keep_earlier).unwrap_or(self.mount.len());
            if content_at < self.mount.len() {
                self.mount[content_at] = MountItem::ScrollContent { id, size };
            } else {
                scroll.content_item = Some((batch, content_at));
                self.mount.push(MountItem::ScrollContent { id, size });
            }
            // Right to left, a horizontal scroll view starts at its right
            // end and keeps its distance from it as the content changes. The
            // start goes before the scrolls already asked for: a
            // `contentOffset`, or a scroll as the view mounts, is where it
            // opens. Content shorter than the viewport lies at the viewport's
            // right (`Core::frame_geometry`) and has nothing to scroll over.
            if kind == Kind::Scroll && scroll.horizontal && rtl {
                match old {
                    None => self.commands.insert(
                        0,
                        (
                            id,
                            Command::ScrollTo {
                                x: (size.width - Points(viewport)).max(Points::ZERO),
                                y: Points::ZERO,
                                animated: false,
                            },
                        ),
                    ),
                    Some(old) => {
                        let viewport = Points(viewport);
                        let dx = size.width.max(viewport) - old.width.max(viewport);
                        if dx != Points::ZERO {
                            // Platforms clamp the offset to the content:
                            // scroll before it shrinks, after it grows.
                            let at = if dx < Points::ZERO {
                                content_at
                            } else {
                                self.mount.len()
                            };
                            let dy = Points::ZERO;
                            self.mount.insert(at, MountItem::ScrollBy { id, dx, dy });
                            self.scroll_issued(key, PendingScroll::By(dx.0));
                        }
                    }
                }
            }
        }
    }

    /// The earliest index in `self.mount` where a newly issued `ScrollBy` for
    /// `id` may be placed without overtaking an earlier counted scroll
    /// (`ScrollBy` or `Command::ScrollTo`) already emitted for `id` in this batch.
    pub(super) fn after_mounted_scroll(&self, id: NodeId) -> usize {
        self.mount
            .iter()
            .rposition(|item| match item {
                MountItem::Command {
                    id: target,
                    command: Command::ScrollTo { .. },
                } => *target == id,
                MountItem::ScrollBy { id: target, dx, dy } => {
                    *target == id && (dx.0 != 0.0 || dy.0 != 0.0)
                }
                _ => false,
            })
            .map_or(0, |at| at + 1)
    }

    /// Merge relative corrections across list layout rounds. An explicit
    /// position command starts a new sequence of corrections.
    pub(super) fn retract_list_scroll(&mut self, key: Key) -> Option<f32> {
        let node = &mut self.nodes[key as usize];
        let id = node.id;
        node.scroll
            .as_ref()?
            .anchor_geometry
            .filter(|&(batch, _, _)| batch == self.batches)?;
        let item = self.mount.iter_mut().rev().find(|item| match item {
            MountItem::ScrollBy { id: target, dx, dy } => {
                *target == id && (dx.0 != 0.0 || dy.0 != 0.0)
            }
            MountItem::Command {
                id: target,
                command: Command::ScrollTo { .. },
            } => *target == id,
            _ => false,
        })?;
        let MountItem::ScrollBy { dx, dy, .. } = item else {
            return None;
        };
        let previous = node.list.as_mut()?.retract_scroll_by()?;
        *dx = Points::ZERO;
        *dy = Points::ZERO;
        self.retracted_list_scroll = true;
        Some(previous)
    }

    /// Measures rendered cells, keeps the visible content anchored, picks
    /// the items to render and positions the cells of every list.
    pub(super) fn update_lists(&mut self, relayout: bool) {
        // Source providers must already have their logical reader while its
        // own window is updated, even before a new parent list is measured.
        let mut update_parents = self.outer_moved || relayout || !self.commands.is_empty();
        if self.outer_moved {
            self.resolve_outer();
        }
        // A cell measured before JS's render of its content arrives would
        // record the size of its empty placeholders.
        let mut awaiting = std::mem::take(&mut self.awaiting_renders);
        self.cells_awaiting_renders(&mut awaiting);
        self.awaiting_renders = awaiting;
        let mut settle_pins = Vec::new();
        for i in 0..self.lists.len() {
            let key = self.lists[i];
            let id = self.nodes[key as usize].id;
            let automatic = self.commands.iter().any(|(target, command)| {
                *target == id
                    && matches!(
                        command,
                        Command::ScrollToIndex {
                            automatic: true,
                            ..
                        }
                    )
            });
            if automatic
                && !self.nodes[key as usize]
                    .list
                    .as_ref()
                    .expect("list")
                    .automatic
            {
                self.nodes[key as usize]
                    .list
                    .as_mut()
                    .expect("list")
                    .automatic = true;
                // Request an initial snapshot even when styles already track these bits.
                let tracked = self.nodes[key as usize].tracked;
                self.update_tracking(key);
                if self.nodes[key as usize].created && self.nodes[key as usize].tracked == tracked {
                    self.mount.push(MountItem::TrackStates {
                        id,
                        states: self.nodes[key as usize].tracked,
                    });
                }
            }
            // Lists in their parent's viewport come after, outer ones first.
            let node = &self.nodes[key as usize];
            let list = node.list.as_ref().expect("list");
            update_parents |= node.created && (list.dirty || list.can_settle_pin());
            if list.parent {
                continue;
            }
            if self.update_list(key, relayout, None) {
                settle_pins.push(key);
            }
        }
        update_parents |= std::mem::take(&mut self.outer_geometry_changed);
        if update_parents {
            for i in 0..self.parent_lists.len() {
                let key = self.parent_lists[i];
                if !self.nodes[key as usize].created {
                    continue;
                }
                // Out of the tree, or not placed yet.
                let Some(outer) = self.outer_input(key) else {
                    if let Some(list) = self.nodes[key as usize].list.as_mut() {
                        list.outer_anchors = false;
                    }
                    continue;
                };
                if let Some(list) = self.nodes[key as usize].list.as_mut() {
                    list.outer_anchors = outer.outer_anchors;
                }
                if self.update_list(key, relayout, Some(outer)) {
                    settle_pins.push(key);
                }
                if self.nodes[outer.view as usize]
                    .list
                    .as_ref()
                    .is_some_and(|l| l.can_settle_pin())
                    && !settle_pins.contains(&outer.view)
                {
                    settle_pins.push(outer.view);
                }
            }
        }
        for key in settle_pins {
            if !self.needs_layout
                && !self.extent_changed
                && self.list_viewport_settled(key)
                && let Some(list) = self.nodes[key as usize].list.as_mut()
            {
                list.unpin();
            }
        }
        if !self.sticky_nodes.is_empty()
            || !self.sticky_scrollers.is_empty()
            || !self.decorated.is_empty()
        {
            self.update_sticky_views(relayout);
        }
        if !self.sticky_views.is_empty() {
            self.send_page_sticky();
        }
    }

    /// Hides the attachments of text `key` (views and images inside it) that
    /// are inside a hidden span, `hidden` when `key` is one, and shows the
    /// others: nothing of a hidden span is drawn or takes presses.
    pub(super) fn hide_attachments(&mut self, key: Key, hidden: bool) {
        let count = self.nodes[key as usize].children.len();
        for i in 0..count {
            let c = self.nodes[key as usize].children[i];
            let child = &self.nodes[c as usize];
            if child.is_overlay() {
                continue;
            }
            match child.kind {
                Kind::RawText | Kind::Overlay => {}
                Kind::Text => {
                    let hidden = hidden || child.view_style.hidden;
                    self.hide_attachments(c, hidden);
                }
                _ if child.layout.is_some() => self.set_hidden_in_text(c, hidden),
                _ => {}
            }
        }
    }

    /// Hides attachment `key` with the hidden span it is in, or shows it
    /// again; sent at once, as [`Core::set_spare`].
    pub(super) fn set_hidden_in_text(&mut self, key: Key, hidden: bool) {
        let node = &mut self.nodes[key as usize];
        if node.hidden_in_text == hidden {
            return;
        }
        node.hidden_in_text = hidden;
        if !node.created {
            // Its new view gets both (`ensure_created`).
            return;
        }
        let (id, props) = (node.id, node.mounted_props());
        let style = self.mounted_view_style(key);
        self.mount.push(MountItem::ViewStyle { id, style });
        self.mount.push(MountItem::ViewProps { id, props });
    }

    /// Hides list cell `key`, which has no item but still shows its last
    /// row (`visibility: hidden` and `accessibilityElementsHidden`), or
    /// shows it again as its list places it. Sent at once: this round's
    /// dirty flags were flushed before the lists' update.
    pub(super) fn set_spare(&mut self, key: Key, spare: bool) {
        let node = &mut self.nodes[key as usize];
        if node.spare == spare {
            return;
        }
        node.spare = spare;
        // A spare cell shows no row for views to follow (`follow.rs`).
        self.follow_changed |= !self.followers.is_empty();
        let node = &self.nodes[key as usize];
        if !node.created {
            // Its new view gets both (`ensure_created`).
            return;
        }
        let (id, props) = (node.id, node.mounted_props());
        let style = self.mounted_view_style(key);
        self.mount.push(MountItem::ViewStyle { id, style });
        self.mount.push(MountItem::ViewProps { id, props });
    }

    /// Hides list cell `key`, which the render window left behind, from
    /// assistive technology, or reads it again as its list places it: its
    /// frame is where its row was laid out last, which rows measured since
    /// may have moved past. Its props only: it stays drawn, out of sight.
    pub(super) fn set_left_behind(&mut self, key: Key, left_behind: bool) {
        let node = &mut self.nodes[key as usize];
        if node.left_behind == left_behind {
            return;
        }
        node.left_behind = left_behind;
        if !node.created || node.spare {
            // Its new view gets them (`ensure_created`), or `set_spare`
            // sends them as it shows the cell again.
            return;
        }
        let (id, props) = (node.id, node.mounted_props());
        self.mount.push(MountItem::ViewProps { id, props });
    }

    /// The borders of list `key`, laid out as `l`, when it scrolls itself:
    /// the start and both sides together along its main axis, then across
    /// it. Its cells lie inside them, as a scroll view's children do, while
    /// the platforms scroll it in its whole frame. A mirrored list counts
    /// from its right.
    pub(super) fn list_border(&self, key: Key, l: &taffy::Layout) -> ((f32, f32), (f32, f32)) {
        let b = &l.border;
        let list = self.nodes[key as usize].list.as_ref().expect("list");
        let x = if list.mirrored { b.right } else { b.left };
        let (x, y) = ((x, b.left + b.right), (b.top, b.top + b.bottom));
        if list.horizontal { (x, y) } else { (y, x) }
    }

    /// [`Core::update_lists`] for list `key`; `outer`: where a list in its
    /// parent's viewport is in the view it is virtualized against.
    pub(super) fn update_list(
        &mut self,
        key: Key,
        relayout: bool,
        outer: Option<parent_viewport::OuterInput>,
    ) -> bool {
        let moved = match &outer {
            Some(o) => self.nodes[key as usize]
                .list
                .as_mut()
                .expect("list")
                .set_outer(o.start, o.offset, o.viewport, o.min, o.max, o.settled),
            None => false,
        };
        let node = &self.nodes[key as usize];
        if !node.created {
            return false;
        }
        // Under `display: none` it has no size, which is no viewport to
        // empty its window by: it keeps its rows bound until it shows again
        // (a page kept alive under a hidden tab).
        if self.displays_none(key) {
            return false;
        }
        let list = node.list.as_ref().expect("list");
        if !(relayout || moved || list.dirty || self.commands.iter().any(|c| c.0 == node.id)) {
            return false;
        }
        let (id, events) = (node.id, node.events);
        let horizontal = list.horizontal;
        let scroll = node.scroll.as_ref().expect("list scroll");
        let l = self.rounded_layout(node.layout.expect("list layout"));
        // `cells_inset`: where the cells start in the list's frame.
        let (main, cross, cells_inset, borders) = match &outer {
            // The view's viewport, and the list's content box across.
            Some(o) => (o.viewport, o.cross, o.inset, (0.0, 0.0)),
            None => {
                let (main, cross) = if horizontal {
                    (l.size.width, l.size.height)
                } else {
                    (l.size.height, l.size.width)
                };
                let (along, across) = self.list_border(key, &l);
                (
                    (main - along.1).max(0.0),
                    (cross - across.1).max(0.0),
                    (along.0, across.0),
                    (along.1, across.1),
                )
            }
        };
        let main_of = |s: taffy::Size<f32>| if horizontal { s.width } else { s.height };

        // Updating the window can reassign slots or append empty ones,
        // but cannot change a cell's layout. Keep its rounded size by
        // slot until placement, never across updates.
        let geometry = |this: &Self, index, cell: Key| {
            let layout = this.nodes.get(cell as usize)?.layout?;
            Some(CellGeometry {
                index,
                cell,
                size: this.rounded_layout(layout).size,
                main_at: 0.0,
            })
        };
        let mut ready = std::mem::take(&mut self.cells_scratch);
        ready.clear();
        ready.extend(list.slots.iter().map(|slot| {
            let index = list.item_to_measure(slot)?;
            geometry(self, index, slot.cell)
        }));
        let sort_for_measure = outer.is_some() || !scroll.dependents.is_empty();
        let extras = list.extras.map(|extra| {
            let layout = self.nodes.get(extra.cell as usize)?.layout?;
            Some((extra.cell, extra.size, self.rounded_layout(layout).size))
        });
        // An inverted list that loads at its start keeps its rows in
        // place when scrolled away from it (`keeps_visible_rows`).
        self.nodes[key as usize]
            .list
            .as_mut()
            .expect("list")
            .loads_at_start = events.contains(EventKind::LoadMoreAtStart);
        let mut extents_changed = false;
        let mut anchor = 0.0;
        // Extras first: a footer that shrank moves the content's end, and
        // rows measured after it are judged against the offset the
        // shrunk content allows (#3925).
        for (kind, extra) in [ExtraKind::Header, ExtraKind::Footer, ExtraKind::Empty]
            .into_iter()
            .zip(extras)
        {
            if let Some((cell, prev_size, size)) = extra
                && self.awaiting_renders.binary_search(&cell).is_err()
            {
                extents_changed |= prev_size != main_of(size);
                let list = self.nodes[key as usize].list.as_mut().expect("list");
                anchor += list.measured_extra(kind, main_of(size));
            }
        }

        let list = self.nodes[key as usize].list.as_mut().expect("list");
        if sort_for_measure {
            let mut order: Vec<usize> = (0..ready.len()).filter(|&i| ready[i].is_some()).collect();
            order.sort_unstable_by_key(|&i| ready[i].as_ref().unwrap().index);
            for i in order {
                let row = ready[i].as_ref().unwrap();
                if self.awaiting_renders.binary_search(&row.cell).is_err() {
                    let size = main_of(row.size);
                    extents_changed |= !list.source_row_matches_layout(row.index, size);
                    anchor += list.measured(row.index, size);
                }
            }
        } else {
            for row in ready.iter().flatten() {
                // A cell waiting for JS keeps its estimate until the holder
                // arrives, even when the cell already has a layout.
                if self.awaiting_renders.binary_search(&row.cell).is_err() {
                    let size = main_of(row.size);
                    extents_changed |= !list.source_row_matches_layout(row.index, size);
                    anchor += list.measured(row.index, size);
                }
            }
        }

        // Its own scroll view's range takes the content inset in; in its
        // parent's viewport, the view around it has the range.
        let inset = match (&outer, self.nodes[key as usize].scroll.as_deref()) {
            (None, Some(scroll)) => {
                let i = scroll.behavior.content_inset;
                if horizontal {
                    (i.left.0, i.right.0)
                } else {
                    (i.top.0, i.bottom.0)
                }
            }
            _ => (0.0, 0.0),
        };
        let mut old_len = self.nodes[key as usize]
            .scroll
            .as_ref()
            .and_then(|s| s.content)
            .map_or(0.0, |c| if horizontal { c.width.0 } else { c.height.0 });
        let node = &mut self.nodes[key as usize];
        let asked = node
            .scroll
            .as_mut()
            .and_then(|s| s.asked.as_mut())
            .filter(|_| outer.is_none());
        let list = node.list.as_mut().expect("list");
        // A scroll asked of it in this commit (`ask_outer`) is in its offset
        // already, which may be past the last end.
        if asked.is_none() {
            list.clamp_to_anchored_end();
        }
        // Not on the first layout: there is nothing to clamp yet.
        let grew = outer.is_none() && list.viewport > 0.0 && main > list.viewport;
        list.resized |= list.viewport > 0.0 && main != list.viewport;
        list.grew |= grew;
        list.viewport = main;
        list.border_start = if outer.is_none() { cells_inset.0 } else { 0.0 };
        list.inset = inset;
        list.offset += anchor;
        // A splice above the viewport already moved the offset, to keep
        // the visible rows in place: like measurements, that says nothing
        // about where the user is.
        let spliced = list.take_splice_anchor();
        anchor += spliced;
        // The queued absolute jump would overwrite a separate ScrollBy.
        if let Some(target) = asked.and_then(|a| a.anchor_instant_target(anchor)) {
            list.jump(list.clamped(target));
            anchor = 0.0;
        }
        // The platform can clamp a shrink before reporting it, or coalesce
        // the smaller extent away. Start the next relative scroll at the same
        // offset in either case, even while the last row waits for a bind.
        if outer.is_none()
            && list.follow_end.is_some()
            && !list.inverted
            && !list.pinned()
            && list.content_len() + borders.0 < old_len
            && !list.user_owns_scroll()
        {
            let clamped = list.offset.min(list.end_offset());
            anchor += clamped - list.offset;
            list.offset = clamped;
        }
        // A row or section growing along the list's axis under its own
        // layout animation (a reveal) moves the end while its frames slide:
        // a scroll to the new end would land at once, ahead of them, so the
        // list keeps its place. A cross-axis or frame-only animation inside
        // a cell does not push the end along.
        let revealing = !self.scoped_layout.is_empty() && {
            let ratio = main_of(self.frame_ratio());
            // A box's rounded extent can vary by 1 device pixel as content above
            // shifts its origin; require growth beyond 1 device pixel to count as
            // a reveal.
            let one_px = if ratio > 0.0 { 1.01 / ratio } else { 0.0 };
            let scoped = &self.scoped_layout;
            scoped.iter().any(|&(scope, _, own_frame)| {
                if own_frame {
                    return false;
                }
                let Ok(k) = self.key(scope) else {
                    return false;
                };
                if k == key || !self.is_within(k, key) {
                    return false;
                }
                let size = self.nodes[k as usize].frame.size;
                let prev = if horizontal {
                    size.width.0
                } else {
                    size.height.0
                };
                let prev = if prev.is_nan() { 0.0 } else { prev };
                self.nodes[k as usize]
                    .layout
                    .is_some_and(|layout| main_of(self.rounded_layout(layout).size) - prev > one_px)
            })
        };
        let list = self.nodes[key as usize].list.as_mut().expect("list");
        list.revealing = revealing;
        // Inverted lists keep their distance from the end instead;
        // `maintainVisibleContentPosition` follows the end near it.
        anchor += list.anchor_end(anchor);
        let parent_cell_relaid = outer.is_some()
            && !self.source_texts.is_empty()
            && extras
                .iter()
                .filter_map(|e| e.map(|(cell, _, _)| cell))
                .chain(ready.iter().flatten().map(|row| row.cell))
                .any(|cell| {
                    self.nodes
                        .get(cell as usize)
                        .is_some_and(|node| node.relaid)
                });
        let explicit = self.nodes[key as usize]
            .scroll
            .as_ref()
            .and_then(|scroll| scroll.asked.as_ref())
            .is_some_and(|asked| asked.to.is_some())
            || self.commands.iter().any(|(target, command)| {
                *target == id
                    && matches!(
                        command,
                        Command::ScrollTo { .. }
                            | Command::ScrollToIndex { .. }
                            | Command::ScrollToEnd { .. }
                    )
            });
        let source_position = self.nodes[key as usize]
            .list
            .as_ref()
            .and_then(|list| list.reading_point().cloned())
            .map(|point| self.reading_position(key, &point));
        let list = self.nodes[key as usize].list.as_mut().expect("list");
        anchor += list.anchor_source(explicit, anchor, source_position);
        // The last scroll command's target moves as its cells are
        // measured: the list follows it.
        let mut retarget = None;
        let (follow, mut check_settle) = self.nodes[key as usize]
            .list
            .as_mut()
            .expect("list")
            .follow_pin_step(anchor);
        match follow {
            Follow::Stay => {}
            Follow::By(delta) => anchor += delta,
            Follow::To { offset, animated } => retarget = Some((offset, animated)),
        }
        // `maintainVisibleContentPosition={{ animated }}`: the end moved
        // away by a large step, so the list animates there instead of
        // jumping, and the pin keeps the animation's target at the end as
        // the content goes on growing.
        let list = self.nodes[key as usize].list.as_mut().expect("list");
        if list.take_animated_end() {
            let end = list.target_offset(PinTarget::End);
            list.pin(Some(PinTarget::End), end, true, false);
            retarget = Some((end, true));
        }

        // The End key's commands, if any, are resolved below with the
        // rest (`Core::key_scrolled`).
        list.key_scrolls.clear();
        // Scroll commands for the list, now that sizes are known: the
        // window follows a jump in this same commit. In its parent's
        // viewport, the view around it scrolls instead.
        let mut outer_to = None;

        for (target, command) in &mut self.commands {
            if *target != id {
                continue;
            }
            let list = self.nodes[key as usize].list.as_mut().expect("list");
            let (pin, animated, automatic) = match *command {
                Command::ScrollToIndex {
                    index,
                    animated,
                    automatic,
                    view_position,
                    view_offset,
                } => (
                    Some(PinTarget::Index {
                        index,
                        view_position: view_position.0,
                        view_offset: view_offset.0,
                    }),
                    animated,
                    automatic,
                ),
                Command::ScrollToEnd { animated } => (Some(PinTarget::End), animated, false),
                Command::ScrollTo { animated, .. } => (None, animated, false),
                _ => continue,
            };
            // `scrollToEnd` takes the scroll back even mid-drag;
            // `scrollTo` / `scrollToIndex` only end a settling release.
            list.command_scrolled(pin == Some(PinTarget::End));
            let offset = match (pin, &*command) {
                (Some(pin), _) => list.target_offset(pin),
                (None, &Command::ScrollTo { x, y, .. }) => {
                    let offset = if horizontal { x.0 } else { y.0 };
                    if outer.is_some() {
                        list.clamped(offset)
                    } else {
                        offset
                    }
                }
                _ => continue,
            };
            if automatic && !list.idle() {
                list.wait_for_idle(pin.expect("automatic index target"), animated);
                check_settle = false;
                retarget = None;
                continue;
            }
            // An offset of the app's own ends the pin.
            list.pin(pin, offset, animated, automatic);
            check_settle = false;
            // A new command replaces the pin's retargeting.
            retarget = None;
            if !animated {
                list.jump(offset);
            }
            if let Some(o) = &outer {
                outer_to = Some((o.start + offset, animated));
                continue;
            }

            let (x, y) = if horizontal {
                (Points(offset), Points::ZERO)
            } else {
                (Points::ZERO, Points(offset))
            };
            *command = Command::ScrollTo { x, y, animated };
        }
        if outer.is_some() {
            // Sent to the view around the list instead, or kept in the
            // automatic target pin until interaction ends.
            self.commands.retain(|(target, command)| {
                *target != id
                    || !matches!(
                        command,
                        Command::ScrollTo { .. }
                            | Command::ScrollToIndex { .. }
                            | Command::ScrollToEnd { .. }
                    )
            });
        }
        if let (Some((offset, animated)), Some(o)) = (retarget, &outer) {
            outer_to = Some((o.start + offset, animated));
        } else if let Some((offset, animated)) = retarget {
            let (x, y) = if horizontal {
                (Points(offset), Points::ZERO)
            } else {
                (Points::ZERO, Points(offset))
            };
            let command = Command::ScrollTo { x, y, animated };
            self.commands.push((id, command));
        }

        // The components' own lists bind in the core, at once (their first
        // window's overscan a round of this commit later, within the cap
        // their viewport's rows set); the runtime's pace their overscan.
        let paced = !self.components.is_virtual_list(id);
        let source_row = self.reading_row(key);
        let list = self.nodes[key as usize].list.as_mut().expect("list");
        list.paced = paced;
        list.cost_first = !paced;
        let mut binds = Vec::new();
        let edges = list.update_window(&mut binds, source_row);
        if edges.end {
            self.events.push(crate::element::JsEvent::Event(
                id,
                EventKind::LoadMore,
                EventPayload::None,
            ));
        }
        if edges.start && events.contains(EventKind::LoadMoreAtStart) {
            self.events.push(crate::element::JsEvent::Event(
                id,
                EventKind::LoadMoreAtStart,
                EventPayload::None,
            ));
        }
        if !binds.is_empty() {
            self.work.list_binds += binds.len() as u64;
            self.list_binds.push(ListBind { list: id, binds });
        }
        if list.paced && list.has_paced() && !self.paced_lists.contains(&id) {
            self.paced_lists.push(id);
        }
        if events.contains(EventKind::ViewableItemsChange) {
            let viewable = list.viewable_items();
            if viewable != list.viewable {
                list.viewable = viewable;
                let (first, last) = viewable.map_or((-1.0, -1.0), |(f, l)| (f as f64, l as f64));
                self.events.push(crate::element::JsEvent::Event(
                    id,
                    EventKind::ViewableItemsChange,
                    EventPayload::Map(vec![
                        ("first", PayloadValue::Number(first)),
                        ("last", PayloadValue::Number(last)),
                    ]),
                ));
            }
        }
        // Raised only for lists that listen: the rows next in the
        // direction of travel, off the frame that scrolled (JS hears it
        // after this commit's batch).
        if events.contains(EventKind::Prefetch) {
            for (first, last) in list.prefetch().into_iter().flatten() {
                self.events.push(crate::element::JsEvent::Event(
                    id,
                    EventKind::Prefetch,
                    EventPayload::Map(vec![
                        ("first", PayloadValue::Number(f64::from(first))),
                        ("last", PayloadValue::Number(f64::from(last))),
                    ]),
                ));
            }
        }

        let parent_offsets_changed = std::mem::take(
            &mut self.nodes[key as usize]
                .list
                .as_mut()
                .expect("list")
                .parent_offsets_changed,
        );
        if !self.source_texts.is_empty() {
            let range = {
                let list = self.nodes[key as usize].list.as_ref().expect("list");
                list.wants_reading_pin(explicit, list.content_len())
            };
            if let Some((start, end)) = range
                && let Some((point, y)) = self.first_visible_source(key, start, end, true)
            {
                self.nodes[key as usize]
                    .list
                    .as_mut()
                    .expect("list")
                    .set_reading_pin(point, y);
            }
        }

        // Position cells that show their item (the window may have
        // changed which ones). Descendant frames only change when the
        // cell was laid out again or hidden (`relaid`).
        // New slots have no cell yet. Existing ones keep their rendered
        // item, but a different assignment can make them ready or not.
        for (i, entry) in ready.iter_mut().enumerate() {
            let slot = self.nodes[key as usize].list.as_ref().expect("list").slots[i];
            let Some(index) = slot.ready() else {
                *entry = None;
                continue;
            };
            if let Some(row) = entry {
                debug_assert_eq!((row.index, row.cell), (index, slot.cell));
                continue;
            }
            // A reclaimed row can become ready without a render. Measure
            // it before computing any positions, without moving the anchor.
            *entry = geometry(self, index, slot.cell);
            if let Some(row) = entry
                && self.awaiting_renders.binary_search(&row.cell).is_err()
            {
                let list = self.nodes[key as usize].list.as_mut().expect("list");
                list.measured_unknown(index, main_of(row.size));
            }
        }
        let list = self.nodes[key as usize].list.as_ref().expect("list");
        let sticky = list.sticky_enabled();
        let content_len = list.content_len();
        let blocks = list.blocks();
        let inverted = list.inverted;
        let inverted_shifted = inverted
            && list.content_size.is_some_and(|c| {
                let prev = if horizontal { c.width.0 } else { c.height.0 };
                prev != content_len
            });
        // Cells left without an item, or not showing theirs yet (a paced
        // bind, or one the frame's rounds did not reach), still show their
        // last one. Those in the render window (the data changed, the list
        // jumped) would show through: move them out of sight. So are those
        // past the end of content that got shorter: hidden or not, they
        // keep a browser's scroll range at its old length, so it neither
        // comes back to the content nor reports that it did. They, the ones
        // never placed, any cell laid out again while unbound (the list
        // resized across its cross axis, or styles/clipping/children changed
        // inside it while its mounted frame stayed stale), any unbound cell
        // overlapping the folded overscan where bound cells are placed, any
        // left-behind cell in an inverted list whose content length changed
        // (shifting every inverted coordinate below a resized row) and, once
        // the items changed, all of them are hidden until placed again
        // ([`Core::set_spare`]); the few the window leaves behind untouched
        // while scrolling are out of sight already and soon reused, so they
        // stay drawn, but screen readers skip them: they would read rows out
        // of the window, by frames rows measured since may have passed
        // ([`Core::set_left_behind`]).
        let (window_start, window_end) = list.render_window();
        let (raw_bound_start, raw_bound_end) = list.bound_window();
        let (mut bound_start, mut bound_end) = (raw_bound_start, raw_bound_end);
        for row in ready.iter_mut().flatten() {
            let cell_main = main_of(row.size);
            // Only inverted rows need their tallest cell to locate the
            // leading edge. Placement uses this same content coordinate.
            let extent = if inverted {
                list.row_extent(row.index).max(cell_main)
            } else {
                cell_main
            };
            row.main_at = list.to_content(list.item_at(row.index), extent);
            let cell_end = row.main_at + cell_main;
            if cell_end > raw_bound_start && row.main_at < raw_bound_end {
                bound_start = bound_start.min(row.main_at);
                bound_end = bound_end.max(cell_end);
            }
        }
        let motion = outer.is_none() && self.list_motion.active();
        if motion {
            let cells: Vec<Key> = list
                .slots
                .iter()
                .map(|s| s.cell)
                .chain(list.extras.iter().map(|e| e.cell))
                .collect();
            self.note_cell_starts(cells);
        }
        let list = self.nodes[key as usize].list.as_ref().expect("list");
        let unbound: Vec<Key> = list
            .slots
            .iter()
            .filter(|s| s.ready().is_none() && s.cell != u32::MAX)
            .map(|s| s.cell)
            .collect();
        let changed = std::mem::take(
            &mut self.nodes[key as usize]
                .list
                .as_mut()
                .expect("list")
                .items_changed,
        );
        for cell in unbound {
            let frame = self.nodes[cell as usize].frame;
            if frame.size.width.0.is_nan() {
                // Never placed: nowhere to move it from.
                self.set_spare(cell, true);
                continue;
            }
            let (start, size) = if horizontal {
                (frame.origin.x.0 - cells_inset.0, frame.size.width.0)
            } else {
                (frame.origin.y.0 - cells_inset.0, frame.size.height.0)
            };
            // Past the end of the content, a browser still scrolls to it.
            let past_end = start + size > content_len + 1.0;
            if !past_end && (start + size <= window_start || start >= window_end) {
                if changed
                    || self.nodes[cell as usize].relaid
                    || inverted_shifted
                    || (start + size > bound_start && start < bound_end)
                {
                    self.set_spare(cell, true);
                } else {
                    self.set_left_behind(cell, true);
                }
                continue;
            }
            self.set_spare(cell, true);
            let away = if horizontal {
                Bounds {
                    origin: Point::new(Points(-HIDDEN), frame.origin.y),
                    ..frame
                }
            } else {
                Bounds {
                    origin: Point::new(frame.origin.x, Points(-HIDDEN)),
                    ..frame
                }
            };
            if frame != away {
                self.set_frame(cell, away);
                self.nodes[key as usize]
                    .list
                    .as_mut()
                    .expect("list")
                    .unplace(cell);
            }
        }
        let mut sticky_cells = Vec::new();
        let place = |this: &mut Self,
                     cell: Key,
                     size: taffy::Size<f32>,
                     mut main_at: f32,
                     (x, width): (f32, f32)| {
            let list = this.nodes[key as usize].list.as_ref().expect("list");
            main_at += cells_inset.0;
            let cell_cross = if horizontal { size.height } else { size.width };
            let x = cells_inset.1 + list.align_cross(x, width, cell_cross);
            let frame = if horizontal {
                rect(main_at, x, size.width, cell_cross)
            } else {
                rect(x, main_at, cell_cross, size.height)
            };
            this.set_frame(cell, frame);
            this.set_left_behind(cell, false);
            this.set_spare(cell, false);
            if std::mem::take(&mut this.nodes[cell as usize].relaid) {
                // A cell that waits to be made (`pace.rs`) made none of
                // its views: they wait with it, placed as culled views
                // are, so the ones that show are made when the cell is,
                // not behind every view that waits out of sight.
                let waits = {
                    let node = &this.nodes[cell as usize];
                    !node.created && node.culled
                };
                let children = std::mem::take(&mut this.nodes[cell as usize].children);
                for &child in &children {
                    if waits {
                        let node = &mut this.nodes[child as usize];
                        if !node.created && !node.is_layout_root() {
                            node.culled = true;
                        }
                    }
                    this.emit_frames(child);
                }
                this.nodes[cell as usize].children = children;
                this.update_overflow(cell);
                this.cells_framed = true;
            }
        };
        // In a terminal the columns are whole Cells of the width the cells
        // were laid out at (`layout_cells`: without the scroll bar's
        // column).
        let unit = self
            .layout
            .grid()
            .map(|g| if horizontal { g.height } else { g.width });
        let columns_cross = {
            let laid = self.nodes[key as usize]
                .list
                .as_ref()
                .expect("list")
                .cells_cross;
            if unit.is_some() && laid.is_finite() {
                laid
            } else {
                cross
            }
        };
        let mut placed = list_motion::Placed::default();
        for &CellGeometry {
            index,
            cell,
            size,
            main_at,
        } in ready.iter().flatten()
        {
            let list = self.nodes[key as usize].list.as_ref().expect("list");
            let column = list.column(columns_cross, list.column_of(index), unit);
            place(self, cell, size, main_at, column);
            let list = self.nodes[key as usize].list.as_mut().expect("list");
            if list.place(index) {
                placed.new.push(cell);
            } else {
                placed.kept.push(cell);
            }
            let list = self.nodes[key as usize].list.as_ref().expect("list");
            if sticky && list.sticky.binary_search(&index).is_ok() {
                let range = list.sticky_range(index, self.nodes[cell as usize].id, main_of(size));
                sticky_cells.push(range);
            }
        }
        let full = self.nodes[key as usize]
            .list
            .as_ref()
            .expect("list")
            .full_width(columns_cross);
        for (extra, at) in extras
            .into_iter()
            .zip([blocks.header, blocks.footer, blocks.body])
        {
            if let Some((cell, _, size)) = extra {
                let list = self.nodes[key as usize].list.as_ref().expect("list");
                let main_at = list.to_content(at, 0.0_f32.max(main_of(size)));
                place(self, cell, size, main_at, full);
                placed.kept.push(cell);
            }
        }
        self.cells_scratch = ready;

        sticky_cells.sort_by_key(|c| c.cell);
        let list = self.nodes[key as usize].list.as_mut().expect("list");
        if let Some(o) = &outer {
            // The view around the list pins them, with its other lists'.
            if sticky_cells != list.sent_sticky {
                let old = std::mem::replace(&mut list.sent_sticky, sticky_cells);
                self.page_sticky_changed(key, o.view, &old);
            }
        } else if sticky_cells != list.sent_sticky {
            // Sent at the end of the commit in one set with the other
            // views it pins (its built-in bar, its sticky views, its lists'
            // rows in its viewport): a set of its rows alone would drop the
            // others and raise its rows above its bar.
            list.sent_sticky = sticky_cells;
            self.sticky_views.push(key);
        }

        let content = if horizontal {
            size_pt(content_len, cross)
        } else {
            size_pt(cross, content_len)
        };
        self.note_list_content_size(key, content);
        if let Some(o) = &outer {
            // The owner was indexed before these rows were measured. Opposite
            // extent changes can move its source lines without resizing the
            // spacer; reconcile that geometry in the same settling round.
            let parent = self.nodes[key as usize].parent;
            if extents_changed {
                if let Some(owner) = self.nodes[o.view as usize].list.as_mut() {
                    owner.dirty = true;
                    self.extent_changed = true;
                } else if self.mark_enclosing_reader_dirty(parent, true) {
                    self.extent_changed = true;
                }
            } else if (parent_offsets_changed || parent_cell_relaid)
                && (!self.source_texts.is_empty() || !self.source_providers.is_empty())
                && self.mark_enclosing_reader_dirty(parent, true)
            {
                self.extent_changed = true;
            }
            // The view around the list scrolls (the commit sends it at
            // its end; a scroll to an offset after the anchoring, which
            // it supersedes), and the list takes its new length in layout.
            if anchor != 0.0 {
                self.forward_outer_anchor(key, *o, anchor);
            }
            if outer_to.is_some() {
                self.ask_outer(o.view, outer_to, 0.0);
            }
            self.sync_spacer(key, false);
            return check_settle;
        }
        // What the platforms scroll in the list's whole frame.
        let content_len = content_len + borders.0;
        let content = if horizontal {
            size_pt(content_len, cross + borders.1)
        } else {
            size_pt(cross + borders.1, content_len)
        };
        // Platforms clamp the offset to the content: grow the content
        // before scrolling, scroll before shrinking it.
        let mut grew = grew;
        if anchor != 0.0 {
            let previous = self.retract_list_scroll(key);
            let node = &mut self.nodes[key as usize];
            let scroll = node.scroll.as_mut().expect("list scroll");
            if let (Some(previous), Some((_, extent, prior_growth))) =
                (previous, scroll.anchor_geometry)
            {
                anchor += previous;
                old_len = extent;
                grew |= prior_growth;
            }
            scroll.anchor_geometry = Some((self.batches, old_len, grew));
        }
        if anchor != 0.0 {
            self.nodes[key as usize]
                .list
                .as_mut()
                .expect("list")
                .issue_scroll_by(anchor);
        }
        let scroll_by = (anchor != 0.0).then(|| {
            let (dx, dy) = if horizontal {
                (Points(anchor), Points::ZERO)
            } else {
                (Points::ZERO, Points(anchor))
            };
            MountItem::ScrollBy { id, dx, dy }
        });
        // Platforms clamp the offset to the content and the viewport:
        // scroll before the viewport grows or the content shrinks, and
        // after the content grows (a shrinking viewport's frame comes
        // first anyway), without overtaking an earlier counted scroll for
        // this view already emitted in this batch.
        let frame_at = grew
            .then(|| {
                let after = self.after_mounted_scroll(id);
                self.mount[after..]
                    .iter()
                    .position(|m| matches!(m, MountItem::Frame { id: f, .. } if *f == id))
                    .map(|offset| after + offset)
            })
            .flatten();
        match (scroll_by, frame_at) {
            // The viewport and the content both grow (rows arriving as a
            // placeholder beside the list goes away, or an inverted list's
            // header growing with its viewport as a panel takes the
            // software keyboard's place): the content first, then the
            // scroll if any, then the frame. A frame grown over the old
            // content clamps the offset to it, and when the end moved by as
            // much as the viewport, no scroll follows to undo that.
            (item, Some(at)) if content_len > old_len => {
                self.set_scroll_content(key, content);
                let queued = self
                    .mount
                    .iter()
                    .rposition(|m| matches!(m, MountItem::ScrollContent { id: c, .. } if *c == id));
                let at = match queued {
                    Some(queued) if queued > at => {
                        let grown = self.mount.remove(queued);
                        self.mount.insert(at, grown);
                        at + 1
                    }
                    _ => at,
                };
                if let Some(item) = item {
                    self.mount.insert(at, item);
                }
            }
            (Some(item), Some(at)) => {
                self.mount.insert(at, item);
                self.set_scroll_content(key, content);
            }
            (Some(item), None) if content_len < old_len => {
                self.set_scroll_content(key, content);
                let after = self.after_mounted_scroll(id);
                if let Some(at) = self.scroll_content_position(key).filter(|&at| at >= after) {
                    self.mount.insert(at, item);
                } else {
                    self.mount.push(item);
                }
            }
            (item, _) => {
                self.set_scroll_content(key, content);
                self.mount.extend(item);
            }
        }
        if motion {
            self.move_list_cells(key, id, horizontal, anchor, placed);
        }
        check_settle
    }

    fn list_cells_settled(&self, list: &ListState) -> bool {
        let Some((first, last)) = list.viewport_items() else {
            return true;
        };
        for i in first..=last {
            if !list.item_measured(i) {
                return false;
            }
            let Some(cell) = list.ready_cell(i) else {
                return false;
            };
            if self.awaiting_renders.binary_search(&cell).is_ok() {
                return false;
            }
            if self.nodes[cell as usize]
                .layout
                .is_some_and(|layout| self.layout.dirty(layout))
            {
                return false;
            }
        }
        true
    }

    fn outer_list_slot(&self, outer_key: Key, mut key: Key) -> Option<CellSlot> {
        while key != NO_KEY {
            let parent = self.nodes[key as usize].parent;
            if parent == outer_key {
                return self.nodes[key as usize].slot;
            }
            key = parent;
        }
        None
    }

    fn list_assigned_cells_settled(&self, list: &ListState) -> bool {
        for slot in &list.slots {
            let Some(i) = slot.index else {
                continue;
            };
            if slot.ready() != Some(i) || !list.item_measured(i) {
                return false;
            }
            if self.awaiting_renders.binary_search(&slot.cell).is_ok() {
                return false;
            }
            if self.nodes[slot.cell as usize]
                .layout
                .is_some_and(|layout| self.layout.dirty(layout))
            {
                return false;
            }
        }
        true
    }

    fn list_viewport_settled(&self, key: Key) -> bool {
        let Some(list) = self.nodes[key as usize].list.as_ref() else {
            return true;
        };
        if list.dirty || !self.list_cells_settled(list) {
            return false;
        }
        if list.parent
            && let Some(outer) = list.outer
            && let Some(outer_node) = self.nodes.get(outer.view as usize)
            && (outer_node
                .scroll
                .as_ref()
                .is_some_and(|s| s.asked.is_some())
                || outer_node
                    .list
                    .as_ref()
                    .is_some_and(|l| l.dirty || !self.list_cells_settled(l)))
        {
            return false;
        }
        let Some((first, last)) = list.viewport_items() else {
            return true;
        };
        if let Some(scroll) = self.nodes[key as usize].scroll.as_ref() {
            for &dep_key in &scroll.dependents {
                let in_viewport = match self.outer_list_slot(key, dep_key) {
                    Some(CellSlot::Item(slot)) => {
                        let Some(item) = list.slots.get(slot as usize).and_then(|s| s.ready())
                        else {
                            continue;
                        };
                        if item > last {
                            continue;
                        }
                        item >= first
                    }
                    Some(CellSlot::Header) => true,
                    _ => continue,
                };
                if self.displays_none(dep_key) {
                    continue;
                }
                let dep_node = &self.nodes[dep_key as usize];
                if !dep_node.created || self.outer_input(dep_key).is_none() {
                    if in_viewport {
                        return false;
                    }
                    continue;
                }
                let Some(dep) = dep_node.list.as_ref() else {
                    continue;
                };
                if dep.dirty
                    || dep.items_changed
                    || dep.spacer.is_some_and(|(_, len)| len != dep.content_len())
                    || dep.has_paced()
                    || (dep.count > 0 && dep.viewport <= 0.0)
                    || dep.source_rows.as_ref().is_some_and(|rows| {
                        rows.provisional || rows.projection_len < rows.source_len
                    })
                {
                    return false;
                }
                if !self.list_cells_settled(dep) || !self.list_assigned_cells_settled(dep) {
                    return false;
                }
            }
        }
        true
    }

    pub(super) fn scroll_content_position(&self, key: Key) -> Option<usize> {
        let node = &self.nodes[key as usize];
        let (batch, hint) = node.scroll.as_ref()?.content_item?;
        (batch == self.batches).then_some(())?;
        let offset = self.mount.get(hint..)?.iter().position(
            |item| matches!(item, MountItem::ScrollContent { id, .. } if *id == node.id),
        )?;
        Some(hint + offset)
    }
}
