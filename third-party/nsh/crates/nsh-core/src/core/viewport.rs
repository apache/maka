//! Resizing, kept text, viewport, scrolling, list keys and event queues.

use super::*;

/// Scroll listener snapshot: throttle, offset, zoomed content size, viewport size, and zoom scale.
pub type ScrollListenerSnapshot = (f32, Point<Points>, Size<Points>, Size<Points>, f32);

impl<M: TextEngine> Core<M> {
    /// A burst of resizes began (`true`) or ended. Meanwhile only text near
    /// the screen is measured and laid out at new widths: what is far from
    /// it keeps its height, and catches up in the commit after the end. A
    /// window's drag gets its frames from what the user sees; a long page
    /// has far more text than the screen shows.
    ///
    /// Ending one drops every text's typesetting state, what texts kept for
    /// the next width included ([`Core::take_text_kept`]).
    pub fn set_resizing(&mut self, resizing: bool) {
        if resizing == self.measure_cache.resizing.is_some() {
            return;
        }
        if resizing {
            self.resizing_commit = self.resizing_commit.wrapping_add(1).max(1);
            self.measure_cache.resizing = Some(self.resizing_commit);
            return;
        }
        self.measure_cache.resizing = None;
        self.measure_cache.clear_prepared();
        self.measure_cache.kept.clear();
        let keys: Vec<(Key, LayoutId)> = self
            .nodes
            .iter()
            .filter_map(|(key, node)| Some((key as Key, node.layout?)))
            .collect();
        for (key, layout) in keys {
            let Some(LeafContext::Text(cx)) = self.layout.get_node_context_mut(layout) else {
                continue;
            };
            cx.prepared = None;
            cx.kept = false;
            if let Some(field) = &mut cx.field {
                field.prepared = None;
            }
            if std::mem::take(&mut cx.held) {
                self.layout.mark_dirty(layout);
                self.needs_layout = true;
                self.resize_settling = true;
                self.queue_text(key);
            }
        }
    }

    /// Whether a commit since the last call kept a text's typesetting state
    /// past the commit: it laid the text out at another width than its last
    /// layout, whatever changed it (the window, or the app itself, as a
    /// sidebar's drag or an animated width does), so a burst of width
    /// changes is under way. Each width of the burst then re-breaks the
    /// text's lines from that state instead of typesetting it again.
    ///
    /// Whoever drives the core lets the state go once the widths settle
    /// ([`Core::release_kept_text`]), or a long page's typesetting stays in
    /// memory: only the end of a burst of resizes ([`Core::set_resizing`])
    /// drops it otherwise. The engine lets it go a short quiet gap after the
    /// last commit this returned true for; a core driven directly (a test, a
    /// benchmark) keeps it until its driver does.
    pub fn take_text_kept(&mut self) -> bool {
        std::mem::take(&mut self.measure_cache.kept_by_commit)
    }

    /// Lets go of the typesetting state texts kept for a burst of width
    /// changes ([`Core::take_text_kept`]). It changes no layout: a text laid
    /// out at another width after it is typeset again. Meant for between
    /// bursts of resizes, which keep every text's state until they end.
    pub fn release_kept_text(&mut self) {
        if self.measure_cache.kept.is_empty() {
            return;
        }
        let mut kept = std::mem::take(&mut self.measure_cache.kept);
        for layout in kept.drain(..) {
            // Its node may be gone, and the id another text's since.
            if let Some(LeafContext::Text(cx)) = self.layout.try_get_node_context_mut(layout)
                && std::mem::take(&mut cx.kept)
            {
                cx.prepared = None;
            }
        }
        if kept.capacity() > MeasureCache::<M::Prepared>::PREPARED_SCRATCH_CAP {
            kept.shrink_to(MeasureCache::<M::Prepared>::PREPARED_SCRATCH_CAP);
        }
        self.measure_cache.kept = kept;
    }

    /// Marks the text within a screen's height of the screen, from where
    /// the last commit put the views, for this commit of a resize. A text
    /// it finds after waiting catches up now.
    pub(super) fn mark_near_screen(&mut self) {
        self.resizing_commit = self.resizing_commit.wrapping_add(1).max(1);
        self.measure_cache.resizing = Some(self.resizing_commit);
        let (width, height) = (self.viewport.width.0, self.viewport.height.0);
        let mut stack = vec![(self.root, 0.0f32, 0.0f32)];
        while let Some((key, x, y)) = stack.pop() {
            let node = &self.nodes[key as usize];
            let frame = node.frame;
            let (mut x, mut y) = (x, y);
            // Not placed yet, or of no size around what overflows it: no
            // telling, so it counts as near.
            // (`Bounds::UNSET` is NaN.)
            if !frame.origin.x.0.is_nan() {
                x += frame.origin.x.0;
                y += frame.origin.y.0;
                let (w, h) = (frame.size.width.0, frame.size.height.0);
                let sized = w > 0.0 && h > 0.0;
                if sized
                    && (x + w < -width || x > 2.0 * width || y + h < -height || y > 2.0 * height)
                {
                    continue;
                }
            }
            if let Some(scroll) = node.scroll.as_deref() {
                x -= scroll.offset.0;
                y -= scroll.offset.1;
            }
            stack.extend(node.children.iter().map(|&child| (child, x, y)));
            if let Some(layout) = node.layout
                && let Some(LeafContext::Text(cx)) = self.layout.get_node_context_mut(layout)
            {
                cx.near_screen = self.resizing_commit;
                if std::mem::take(&mut cx.held) {
                    self.layout.mark_dirty(layout);
                    self.queue_text(key);
                }
            }
        }
    }

    /// Changes the size of the root view.
    pub fn set_viewport(&mut self, viewport: Size<Points>) {
        if viewport != self.viewport {
            self.viewport = viewport;
            self.resize_settling = true;
            let root = self.nodes[self.root as usize].layout.expect("root layout");
            self.layout.set_style(root, root_style(viewport));
            self.needs_layout = true;
            // Restyles what follows the window's size (`apply_environment`).
            self.components_viewport(viewport);
        }
    }

    /// The platform scrolled a scroll view or list to `(x, y)`, having
    /// applied `applied` of the scrolls the core issued to it
    /// (`MountItem::ScrollBy` and `Command::ScrollTo` of lists). Returns the
    /// displacement since the previous report (for lists, excluding
    /// core-issued anchoring corrections and instant jumps).
    pub fn set_scroll_offset(
        &mut self,
        id: NodeId,
        offset: Point<Points>,
        applied: u32,
    ) -> Point<Points> {
        let (x, y) = (offset.x.0, offset.y.0);
        let Ok(key) = self.key(id) else {
            return Point::default();
        };
        let node = &mut self.nodes[key as usize];
        let frame = node.frame.size;
        let horizontal = node.scroll.as_ref().is_some_and(|s| s.horizontal);
        let limits = node
            .scroll
            .as_ref()
            .and_then(|s| scroll_axis_limits(s, frame));
        let mut dependents = false;
        let mut moved = false;
        let mut delta = (0.0f32, 0.0f32);
        if let Some(scroll) = node.scroll.as_mut() {
            let old = scroll.offset;
            moved = old != (x, y);
            delta = (x - old.0, y - old.1);
            // A scroll the core sent is a jump, not the user's motion.
            let issued = scroll.target.is_some_and(|(n, _)| n <= applied);
            scroll.step = match issued {
                true => (0.0, 0.0),
                false => delta,
            };
            scroll.offset = (x, y);
            if issued {
                scroll.target = None;
            }
            if let Some(landing) = scroll.landing.as_mut() {
                landing.applied(applied);
            }
            if !scroll.pending.is_empty() {
                let prev_main = list::replay_clamped(
                    if horizontal { old.0 } else { old.1 },
                    &scroll.pending,
                    limits,
                );
                scroll.pending.retain(|&(n, _)| n > applied);
                let new_main =
                    list::replay_clamped(if horizontal { x } else { y }, &scroll.pending, limits);
                if horizontal {
                    delta.0 = new_main - prev_main;
                } else {
                    delta.1 = new_main - prev_main;
                }
            }
            if !scroll.dependents.is_empty() {
                dependents = true;
            }
        }
        let mut reported_moved = false;
        if let Some(list) = node.list.as_mut() {
            let (list_moved, main_delta) =
                list.reported_clamped(if horizontal { x } else { y }, applied, limits);
            reported_moved = list_moved;
            if !list.parent {
                if horizontal {
                    delta.0 = main_delta;
                } else {
                    delta.1 = main_delta;
                }
            }
        }
        if moved {
            self.edge_reported(key, applied);
        }
        self.cull_moved(key);
        if dependents {
            self.dependents_dirty(key);
        }
        if reported_moved && !self.source_texts.is_empty() {
            let range = {
                let node = &self.nodes[key as usize];
                node.list.as_ref().and_then(|list| {
                    let committed_len = node
                        .scroll
                        .as_ref()
                        .and_then(|s| s.content)
                        .map_or_else(|| list.content_len(), |c| c.height.0);
                    list.wants_reading_pin(false, committed_len)
                })
            };
            if let Some((start, end)) = range
                && let Some((point, y)) = self.first_visible_source(key, start, end, false)
            {
                self.nodes[key as usize]
                    .list
                    .as_mut()
                    .expect("list")
                    .set_reading_pin(point, y);
            }
        }
        // Views that follow an element in what it scrolls go with it
        // (`follow.rs`).
        self.follow_changed |= moved && !self.followers.is_empty();
        // A link's hint placed where the pointer came over it would be left
        // behind by the content (`Core::overlay_scrolled`).
        if moved && !self.overlays.is_empty() {
            self.overlay_scrolled(key);
        }
        crate::geometry::point(Points(delta.0), Points(delta.1))
    }

    /// Handles a scroll key for `id`. Native desktops request vertical
    /// Home and End before moving; the core can expose the destination with
    /// its rows. For keys the platform already moved, a list follows End
    /// while its estimates settle, or releases the earlier key target.
    pub fn key_scrolled(&mut self, id: NodeId, key_move: crate::scroll::KeyMove) {
        let Ok(key) = self.key(id) else { return };
        let env = &self.components.environment;
        if env.os.is_desktop() && env.platform.is_none() {
            if self.key_edge(key, key_move) {
                return;
            }
            self.cancel_key_edge(key);
            if key_move != crate::scroll::KeyMove::End {
                self.cancel_list_keys(key);
                return;
            }
        }
        if !self.nodes[key as usize]
            .list
            .as_ref()
            .is_some_and(|l| l.follows_end_key())
        {
            return;
        }
        if key_move == crate::scroll::KeyMove::End {
            self.queue_list_key(key, Command::ScrollToEnd { animated: true });
            return;
        }
        self.cancel_list_keys(key);
    }

    pub(super) fn queue_list_key(&mut self, key: Key, command: Command) {
        let node = &mut self.nodes[key as usize];
        let id = node.id;
        let list = node.list.as_mut().expect("list");
        let mut commands = self.commands.iter().filter(|(to, _)| *to == id);
        let queued = commands.clone().count() as u32;
        // A held key continues to follow its target, including across queues.
        let repeat = match list.key_scrolls.last() {
            Some(&n) => n + 1 == queued && commands.next_back().is_some_and(|(_, c)| *c == command),
            None => {
                queued == 0 && matches!(command, Command::ScrollToEnd { .. }) && list.follows_end()
            }
        };
        if !repeat {
            list.key_scrolls.push(queued);
            self.commands.push((id, command));
        }
    }

    pub(super) fn cancel_list_keys(&mut self, key: Key) {
        let node = &mut self.nodes[key as usize];
        let id = node.id;
        let Some(list) = node.list.as_mut() else {
            return;
        };
        list.unpin();
        let ends = std::mem::take(&mut list.key_scrolls);
        // The latest first, so the places of the earlier ones hold.
        for &n in ends.iter().rev() {
            let at = self
                .commands
                .iter()
                .enumerate()
                .filter(|(_, (to, _))| *to == id)
                .nth(n as usize)
                .map(|(at, _)| at);
            if let Some(at) = at {
                self.commands.remove(at);
            }
        }
    }

    /// Keeps the rows of virtual lists that hold `nodes` rendered, out of
    /// the render window too, until the next call: the ends of a text
    /// selection across a list's rows, whose texts must outlive scrolling
    /// away (a recycled cell would show another row). Replaces the last
    /// call's; none releases them. The rows holding the keyboard focus or
    /// an open overlay are kept anyway ([`Core::sync_kept`]).
    pub fn set_kept(&mut self, nodes: &[NodeId]) {
        self.selection_kept.clear();
        self.selection_kept.extend_from_slice(nodes);
        self.sync_kept();
    }

    /// Keeps the rows of lists rendered wherever they scroll while they
    /// hold what must outlive scrolling away: [`Core::set_kept`]'s nodes,
    /// the keyboard focus, open overlays (a row's menu or popover) and the
    /// source of a drag. A recycled cell would show another row, drop the
    /// focus, close the overlay and move the source's `dragging` state to
    /// another row (whether or not the drag shows a preview). Each list's kept rows are all that hold one; in a list in
    /// another list's row, both rows are kept. The rows on either side of
    /// the focus's are kept with it, so that the platform's Tab and
    /// Shift+Tab, which only reach views that exist, move on to the next
    /// row in the list rather than past it, however far the window lags
    /// (the row the focus reaches then scrolls into view, which renders
    /// the rows around it).
    pub(super) fn sync_kept(&mut self) {
        let mut holders = std::mem::take(&mut self.kept_scratch);
        holders.clear();
        holders.extend(
            self.selection_kept
                .iter()
                .filter_map(|&id| self.key(id).ok()),
        );
        let focus = self
            .focus
            .filter(|&(key, id)| self.nodes.get(key as usize).is_some_and(|n| n.id == id))
            .map(|(key, _)| key);
        holders.extend(focus);
        holders.extend(self.drag.source().and_then(|id| self.key(id).ok()));
        // A shown overlay is in `shown_overlays`: not every hint of a document.
        let at = holders.len();
        holders.extend(
            self.overlay_state
                .shown_overlays
                .iter()
                .copied()
                .filter(|&key| {
                    self.overlay(key)
                        .is_some_and(|o| o.host.is_some() && o.config.hint.is_none())
                }),
        );
        holders[at..].sort_unstable();
        let mut kept: Vec<(Key, u32)> = Vec::new();
        for &holder in &holders {
            let mut key = holder;
            // Up to each cell: an ancestor whose parent is a list holding
            // it in a slot.
            loop {
                let parent = self.nodes[key as usize].parent;
                if parent == NO_KEY {
                    break;
                }
                if let Some(list) = self.nodes[parent as usize].list.as_ref()
                    && let Some(index) = list
                        .slots
                        .iter()
                        .find(|s| s.cell == key)
                        .and_then(|s| s.index)
                {
                    kept.push((parent, index));
                    if focus == Some(holder) {
                        if index > 0 {
                            kept.push((parent, index - 1));
                        }
                        if index + 1 < list.count {
                            kept.push((parent, index + 1));
                        }
                    }
                }
                key = parent;
            }
        }
        self.kept_scratch = holders;
        if kept.is_empty() && self.kept_lists.is_empty() {
            return;
        }
        let mut lists: Vec<Key> = kept.iter().map(|&(list, _)| list).collect();
        lists.sort_unstable();
        lists.dedup();
        for &list in self.kept_lists.iter().filter(|l| !lists.contains(l)) {
            if let Some(state) = self
                .nodes
                .get_mut(list as usize)
                .and_then(|n| n.list.as_mut())
            {
                state.set_kept(Vec::new());
            }
        }
        for &list in &lists {
            let items = kept
                .iter()
                .filter(|&&(l, _)| l == list)
                .map(|&(_, i)| i)
                .collect();
            if let Some(state) = self.nodes[list as usize].list.as_mut() {
                state.set_kept(items);
            }
        }
        self.kept_lists = lists;
    }

    /// The platform scrolled the text of multiline input `id` to `offset`,
    /// its text `content` large in a `viewport` (reported while a built-in
    /// bar or a scroll watch follows it, `InputConfig::report_scroll`).
    pub fn set_input_scroll(
        &mut self,
        id: NodeId,
        offset: Point<Points>,
        content: Size<Points>,
        viewport: Size<Points>,
    ) {
        let Ok(key) = self.key(id) else { return };
        if let Some(input) = self.nodes[key as usize].input.as_mut() {
            input.scroll = Some(InputScroll {
                offset,
                content,
                viewport,
            });
        }
    }

    /// The platform zoomed scroll view `id` to `scale`: positive and
    /// finite, as a scale. Invalid reports are rejected.
    pub fn set_zoom(&mut self, id: NodeId, scale: f32) {
        if !(scale.is_finite() && scale > 0.0) {
            log::warn!("ignoring invalid zoom scale {scale} reported for {id}");
            return;
        }
        let Ok(key) = self.key(id) else { return };
        if let Some(scroll) = self.nodes[key as usize].scroll.as_mut()
            && scroll.zoom != scale
        {
            scroll.zoom = scale;
            self.outer_geometry_changed |= !scroll.dependents.is_empty();
        }
    }

    /// A registered native component reported its own size: it is laid out
    /// at it where its style leaves a dimension open.
    pub fn set_component_size(&mut self, id: NodeId, size: Size<Points>) {
        let Ok(key) = self.key(id) else { return };
        let Some(layout) = self.nodes[key as usize].layout else {
            return;
        };
        if let Some(LeafContext::Native(own)) = self.layout.get_node_context_mut(layout)
            && *own != Some(size)
        {
            *own = Some(size);
            self.layout.mark_dirty(layout);
            self.needs_layout = true;
        }
    }

    /// What `onScroll` reports for scroll view `id`, if it listens to it:
    /// the minimum milliseconds between events, the offset in the committed
    /// content's coordinates (with pending core scrolls replayed), the
    /// content size (zoomed), the viewport size and the zoom scale.
    pub fn scroll_listener(&self, id: NodeId) -> Option<ScrollListenerSnapshot> {
        let node = &self.nodes[self.key(id).ok()? as usize];
        if !node.events.contains(EventKind::Scroll) {
            return None;
        }
        let scroll = node.scroll.as_ref()?;
        let frame = node.frame.size;
        let content = scroll.content.unwrap_or(frame);
        let z = scroll.zoom;
        let zoomed = content * z;
        let (x, y) = if let Some(list) = node.list.as_ref().filter(|l| !l.parent) {
            if scroll.horizontal {
                (list.offset, scroll.offset.1)
            } else {
                (scroll.offset.0, list.offset)
            }
        } else if !scroll.pending.is_empty() {
            let limits = scroll_axis_limits(scroll, frame);
            if scroll.horizontal {
                (
                    list::replay_clamped(scroll.offset.0, &scroll.pending, limits),
                    scroll.offset.1,
                )
            } else {
                (
                    scroll.offset.0,
                    list::replay_clamped(scroll.offset.1, &scroll.pending, limits),
                )
            }
        } else {
            scroll.offset
        };
        Some((
            scroll.event_throttle_ms,
            crate::geometry::point(Points(x), Points(y)),
            zoomed,
            frame,
            z,
        ))
    }

    /// Moves list render requests produced by the last commit into `out`:
    /// what must bind before the frame shows (cells whose item moved, cells
    /// in the viewport and just ahead of it). The rest of the overscan
    /// waits ([`Core::take_paced_list_binds`]).
    pub fn take_list_binds(&mut self, out: &mut Vec<ListBind>) {
        out.append(&mut self.list_binds);
    }

    /// Whether lists have overscan cells waiting to bind.
    pub fn has_paced_list_binds(&self) -> bool {
        !self.paced_lists.is_empty()
    }

    /// Hands out up to `cells` of the overscan cells waiting to bind, one
    /// per list in turn (a nested list is not starved by its parent), each
    /// list's nearest its leading edge first. The lists served last wait
    /// behind the others for the next call, so a budget smaller than the
    /// busy lists still reaches each in turn. What a list assigns now is
    /// what waits: cells it left or whose items went are never handed out,
    /// and lists gone or with nothing waiting are dropped.
    pub fn take_paced_list_binds(&mut self, cells: usize, out: &mut Vec<ListBind>) {
        let mut left = cells;
        let mut lists = std::mem::take(&mut self.paced_lists);
        let mut one = std::mem::take(&mut self.paced_scratch);
        let start = out.len();
        // The lists the last pass served and kept: the front of `lists`.
        let mut served = 0;
        while left > 0 && !lists.is_empty() {
            served = 0;
            lists.retain(|&id| {
                let Some(list) = self
                    .key(id)
                    .ok()
                    .and_then(|key| self.nodes[key as usize].list.as_mut())
                else {
                    return false;
                };
                if left == 0 {
                    return list.has_paced();
                }
                one.clear();
                left -= list.take_paced(1, &mut one);
                if let Some((slot, index)) = one.pop() {
                    match out[start..].iter_mut().find(|b| b.list == id) {
                        Some(bind) => bind.binds.push((slot, index)),
                        None => out.push(ListBind {
                            list: id,
                            binds: vec![(slot, index)],
                        }),
                    }
                }
                let keep = list.has_paced();
                served += usize::from(keep);
                keep
            });
        }
        self.work.list_binds += (cells - left) as u64;
        // Those not reached this time go first next time.
        lists.rotate_left(served);
        self.paced_lists = lists;
        self.paced_scratch = one;
    }

    /// Whether events wait for [`Core::take_events`].
    pub fn has_events(&self) -> bool {
        !self.events.is_empty()
    }

    /// Moves what the core hands JS (events it raised, such as
    /// `onLoadMore` and `onLayout`, Rust components' events, calls'
    /// results) into `out`, in order.
    pub fn take_events(&mut self, out: &mut Vec<crate::element::JsEvent>) {
        if !self.asked_rows.is_empty() {
            let rows = std::mem::take(&mut self.asked_rows);
            self.events.push(crate::element::JsEvent::Rows(rows));
        }
        out.append(&mut self.events);
        // The caller hands them to JS before the next commit: what waits for
        // the app's answer to them runs there ([`crate::element::after_answer`]).
        self.components.executor.hand_answers();
    }

    /// Moves queued events into `out` during synchronous input routing,
    /// leaving [`crate::element::after_answer`] closures waiting until the
    /// commit round has rendered the component's pending state.
    pub fn take_emitted_events(&mut self, out: &mut Vec<crate::element::JsEvent>) {
        out.append(&mut self.events);
    }

    /// Whether the next commit runs closures that waited for the app's
    /// answer to events taken already ([`crate::element::after_answer`]):
    /// the engine commits again rather than leave them for later input.
    pub fn has_due_answers(&self) -> bool {
        self.components.executor.has_due_answers() || !self.rust_asked.is_empty()
    }
}
