//! Committing a batch: rounds, work counts and tree order tracking.

use super::*;

impl<M: TextEngine> Core<M> {
    /// Finishes a turn: rebuilds text, runs layout, updates lists and
    /// returns the mount items, or `None` when nothing changed.
    pub fn commit(&mut self) -> Option<MountBatch> {
        let batch = self.commit_items();
        // The hosts the children left have rendered: an entry left (a host
        // that made no element for the child) must not spare a later one.
        self.components.left_each.clear();
        if let Some(batch) = &batch {
            self.work.commits += 1;
            self.work.mount_items += batch.items.len() as u64;
        }
        batch
    }

    /// The work done since the core was created ([`WorkCounts`]).
    pub fn work_counts(&self) -> WorkCounts {
        WorkCounts {
            layouts: self.layout.computed,
            text_measures: self.measure_cache.measures,
            layout_cache_hits: self.layout.lookups.saturating_sub(self.layout.computed),
            text_cache_hits: self.measure_cache.hits,
            text_prepares: self.measure_cache.prepares,
            text_layout_shared: self.measure_cache.laid_shared,
            ..self.work
        }
    }

    /// [`Core::commit`] without counting it.
    pub(super) fn commit_items(&mut self) -> Option<MountBatch> {
        self.start_laps();
        if !self.components.parted.is_empty() {
            self.release_parted();
        }
        self.measure_cache.commit_seq += 1;
        self.attachments_fitted.clear();
        self.flush_detached_all();
        // The last round's events were dispatched: a geometry no one took
        // is stale (its node went).
        self.geometries.clear();
        // The downloads' file work and deadlines: their events and
        // commands go out with this commit.
        self.poll_downloads();
        // JS has handled the events taken before this commit and its ops
        // are applied: what waited for that sees the app's props, and what
        // it changes renders with them.
        if self.components.executor.has_due_answers() {
            self.run_answers();
        }
        self.pace_commit();
        self.sync_quit_requests();
        for c in &mut self.containers {
            c.seen.clear();
        }
        self.lap(Phase::Components);
        let mut commit_anchors = Vec::new();
        self.commit_round(&mut commit_anchors);
        // The components' own lists bind the cells the layout asked for
        // here, and lay out again (JS's lists ask JS, through the engine);
        // a list in its parent's viewport that changed length lays the
        // page out again, so it settles in this batch.
        // Views watching scroll views they did not make hear what this
        // round moved, and what they change goes out in this batch too.
        let mut settled = false;
        self.measure_runs.clear();
        for _ in 0..MAX_VIRTUAL_ROUNDS {
            let watched = self.sync_watches();
            // A built-in bar asked for while this round rendered (the app
            // set its theme) is made in this batch too.
            settled = !self.bind_virtual_lists()
                && !std::mem::take(&mut self.extent_changed)
                && !watched
                && !std::mem::take(&mut self.cull_made)
                && !std::mem::take(&mut self.placeholders_resized)
                // Texts whose attachments took their new width.
                && !std::mem::take(&mut self.attachments_resized)
                // Views queried by `@md:` classes that changed size.
                && !self.sync_containers()
                && self.scrollbars_pending.is_empty()
                // Rust rows culling asked for are made in this batch.
                && self.rust_asked.is_empty();
            self.lap(Phase::Lists);
            if settled {
                break;
            }
            self.commit_round(&mut commit_anchors);
        }
        // Rounds that never settled stop here. A measure watch still
        // moving its own element (its placing moves it again) takes this
        // layout as seen, or every later commit would run the rounds again.
        if !settled {
            self.settle_measure_watches();
        }
        if !self.outer_asked.is_empty() {
            self.send_outer_scrolls();
        }
        // Once the rounds made the views of a hot update.
        if self.hot_focus.is_some() && self.keep_hot_focus() {
            self.commit_round(&mut commit_anchors);
        }
        // What mounted in the rounds listens already.
        let quit = self.sync_quit_requests();
        self.lap(Phase::Lists);
        if quit {
            self.commit_round(&mut Vec::new());
        }
        // Commands too can make culled views after layout.
        self.flush_overflow();
        self.flush_list_content_sizes();
        // Settle relations after late culling, list parking, or overlay unmounts.
        if !self.relators.is_empty() {
            self.sync_relations();
            if !self.queue.is_empty() {
                self.flush_dirty();
            }
        }
        // The shared elements pair once the commit is laid out: the copies
        // of their content laid out at their other ends take the states
        // equal texts shared in its rounds.
        self.pair_shared_elements();
        // Those states go once it is laid out, as each block's own went in
        // its round.
        if self.measure_cache.resizing.is_none() {
            self.measure_cache.shared.clear();
        }
        if !self.shared.hero_changed.is_empty() {
            self.send_hero_links();
        }
        if !self.shared.zoom_changed.is_empty() {
            self.send_zoom_sources();
        }
        self.ready_focused();
        if std::mem::take(&mut self.disabled_focus) {
            self.blur_disabled_input();
        }
        self.split_scoped_frames();
        self.mark_shader_inputs();
        if !self.transition_starts.is_empty() {
            // Before the changes they are about: the platform pictures what
            // showed before them.
            let starts = std::mem::take(&mut self.transition_starts);
            self.mount.splice(0..0, starts);
        }
        if std::mem::take(&mut self.tab_places_stale)
            && !self.overlay_state.shown_overlays.is_empty()
        {
            self.order_overlays_for_tab();
        }
        if std::mem::take(&mut self.tree_order_changed)
            && (!self.tree_order_on_restack || self.z_restacked)
        {
            let mut order = Vec::new();
            let mut pending = vec![self.root];
            let mut cells = Vec::new();
            while let Some(key) = pending.pop() {
                let node = &self.nodes[key as usize];
                if node.created {
                    order.push(node.id);
                }
                match &node.list {
                    // A list recycles its cells, so they are not in their
                    // rows' order among its children: they go as they are
                    // on screen, along the list's axis, then across it.
                    Some(list) if node.children.len() > 1 => {
                        cells.clear();
                        cells.extend_from_slice(&node.children);
                        let start = |k: &Key| {
                            let at = self.nodes[*k as usize].frame.origin;
                            if list.horizontal {
                                (at.x.0, at.y.0)
                            } else {
                                (at.y.0, at.x.0)
                            }
                        };
                        cells.sort_by(|a, b| {
                            let (a, b) = (start(a), start(b));
                            a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
                        });
                        pending.extend(cells.iter().rev().copied());
                    }
                    _ => pending.extend(node.children.iter().rev().copied()),
                }
            }
            self.mount.push(MountItem::TreeOrder(order));
        }
        if std::mem::take(&mut self.retracted_list_scroll) {
            self.mount.retain(|item| {
                !matches!(item, MountItem::ScrollBy { dx, dy, .. } if dx.0 == 0.0 && dy.0 == 0.0)
            });
        }
        self.drop_superseded_keymaps();
        self.end_laps(Phase::Mount);
        let out =
            if self.mount.is_empty() || matches!(self.mount[..], [MountItem::LayoutAnimation(_)]) {
                self.mount.clear();
                None
            } else {
                self.batches += 1;
                self.scale_mount();
                Some(MountBatch {
                    items: std::mem::take(&mut self.mount),
                })
            };
        self.settle_unparented();
        out
    }

    fn settle_unparented(&mut self) {
        if self.newly_unparented.is_empty() {
            return;
        }
        let persisted = self.newly_unparented.drain(..).any(|(key, id)| {
            self.nodes
                .get(key as usize)
                .is_some_and(|n| n.id == id && n.parent == NO_KEY)
        });
        if persisted {
            self.unparented_seq = self.unparented_seq.wrapping_add(1);
        }
    }

    /// Number of live non-root nodes currently unattached to the tree
    /// (either unlinked or never inserted).
    pub fn unparented_nodes(&self) -> usize {
        self.unparented_nodes
    }

    /// Monotonic counter advanced whenever a commit leaves newly unparented nodes.
    pub fn unparented_seq(&self) -> u64 {
        self.unparented_seq
    }

    /// Include logical document order in mount batches for a platform's focus traversal.
    /// Native sibling insertions describe paint order and can differ because of `zIndex`.
    pub fn set_tree_order_tracking(&mut self, enabled: bool) {
        self.track_tree_order = enabled;
        self.tree_order_changed = enabled;
        self.tree_order_on_restack = false;
    }

    /// [`Self::set_tree_order_tracking`] for a platform that keeps native
    /// views in tree order unless a `zIndex` restacks one (its Tab follows
    /// the native order): the order goes out only once a view has a
    /// `zIndex`, so apps without one never pay for rebuilding it (#6276).
    pub fn set_tree_order_on_restack(&mut self, enabled: bool) {
        self.track_tree_order = enabled;
        self.tree_order_changed = enabled;
        self.tree_order_on_restack = enabled;
    }

    /// Leave the release of a large page a view replaces to the next commit,
    /// so that the page in its place is not kept waiting for it. Whoever sets
    /// it commits again once it sent a batch while
    /// [`Self::has_parted_pages`].
    #[doc(hidden)]
    pub fn set_page_parting(&mut self, enabled: bool) {
        self.components.parts_pages = enabled;
    }

    /// Whether the last commit left pages to release
    /// ([`Self::set_page_parting`]).
    #[doc(hidden)]
    pub fn has_parted_pages(&self) -> bool {
        !self.components.parted.is_empty()
    }

    /// Mount the states views show as parts of a control
    /// ([`MountItem::ProjectStates`]: a list's highlighted option, the
    /// code input's next cell) for a platform that marks them itself, as
    /// a terminal does: elsewhere the app's classes alone show them. Set
    /// before the first commit.
    pub fn set_projected_state_mounting(&mut self, enabled: bool) {
        self.mount_projected = enabled;
    }

    /// One round of a commit: views, layout, lists, commands, into the
    /// mount items.
    pub(super) fn commit_round(&mut self, commit_anchors: &mut Vec<resize_anchor::ResizeAnchor>) {
        // Pointers components pass on, onto the layout they were over.
        if !self.components.hovers.is_empty() {
            self.pass_hovers();
        }
        // The built-in scroll bars that come, rendered with the rest.
        if !self.scrollbars_pending.is_empty() {
            self.sync_scrollbars();
        }
        // The Rust rows culling asked for, made with the views.
        self.make_rust_rows();
        // The views' patches and the views to make first.
        self.render_components();
        self.lap(Phase::Components);
        self.flush_detached_all();
        // The children that moved, the app's and those the components just
        // placed, styled at their places before anything reads their styles
        // (`position: fixed`, the color they pass on).
        self.flush_positions();
        self.prepare_reveals();
        // The focus reported since, after the components made and released
        // what they did: one change of the chain, the views both chains
        // share untouched.
        let visible_moved = std::mem::take(&mut self.focus_visible_moved);
        // A blur no focus followed yet waits for the frame (`blur_held`).
        let held = self.blur_held && self.focus.is_none() && !self.focus_chain.is_empty();
        if self.focus_moved && !held {
            self.update_focus_within();
            self.update_focus_visible();
            // The hints the focus came to or left.
            if !self.overlays.is_empty() {
                self.focus_hints();
            }
        } else if visible_moved {
            // A key typed with the focus where it is shows its ring, and no
            // hint: a hint shows only for a focus the keyboard moved.
            self.update_focus_visible();
        }
        self.sync_pointer_keymap();
        self.sync_colors();
        self.sync_ch();
        self.sync_fixed();
        if std::mem::take(&mut self.modals_dirty) && self.modal_count > 0 {
            self.sync_hidden_modals();
        }
        self.sync_overlays();
        if std::mem::take(&mut self.key_ancestry_dirty) {
            self.sync_key_parents();
            self.sync_key_contents();
        }
        // The rows holding the focus, an open overlay or a drag's source
        // stay rendered, before the lists update their windows.
        if self.focus.is_some()
            || !self.overlay_state.shown_overlays.is_empty()
            || self.drag.source().is_some()
            || !self.kept_lists.is_empty()
        {
            self.sync_kept();
        }
        self.sync_back();
        self.sync_back_progress();
        self.sync_keys();
        // Platforms animate the frames, insertions and removals that follow
        // in the batch; ops may already have queued some.
        self.sync_env();
        if !self.font_sized_pending.is_empty() {
            self.sync_font_sized_canvases();
        }
        if let Some(animation) = self.layout_animation.take() {
            self.note_list_motion(animation);
            self.mount.insert(0, MountItem::LayoutAnimation(animation));
            // Asked for while this round rendered, after a page was parted
            // with ([`Self::can_part`]): platforms animate a removal only
            // while the deletion is in the animation's batch.
            self.release_parted();
        }
        self.flush_pointer_events();
        if !self.relators.is_empty() {
            self.sync_relations();
        }
        self.flush_dirty();
        self.lap(Phase::Flush);
        let relayout = self.needs_layout;
        if relayout {
            self.needs_layout = false;
            self.cull_epoch += 1;
            let settling = std::mem::take(&mut self.resize_settling);
            if (settling || self.measure_cache.resizing.is_some()) && commit_anchors.is_empty() {
                *commit_anchors = self.resize_anchors();
            }
            if self.measure_cache.resizing.is_some() {
                self.mark_near_screen();
            }
            // Boundaries first: what they give back may dirty what is
            // around them, laid out next.
            let relaid = self.relayout_boundaries();
            // Only walk the main tree when it was laid out again (a change
            // inside a list cell leaves it untouched).
            if self.layout_main() {
                let root = self.root;
                let children = std::mem::take(&mut self.nodes[root as usize].children);
                for &child in &children {
                    if !self.nodes[child as usize].is_layout_root() {
                        self.emit_frames(child);
                    }
                }
                self.nodes[root as usize].children = children;
            }
            // Screens and modals, then list cells (lists may live in them).
            self.layout_roots();
            self.layout_cells();
            for key in relaid {
                self.emit_frames(key);
            }
            if !commit_anchors.is_empty() {
                self.keep_resize_anchors(commit_anchors);
            }
            if !self.edge_pinned.is_empty() {
                self.keep_edge_pins();
            }
        }
        self.lap(Phase::Layout);
        // Placeholders sized again are laid out again, in another round,
        // before culling looks at them.
        let sized = relayout && !self.placeholders.is_empty() && self.size_placeholders();
        if sized {
            self.cull_dirty = true;
        } else if self.cull_dirty || (relayout && !self.culling.is_empty()) {
            // The views a scroll view culls that came within its window.
            self.sync_culled();
        }
        self.lap(Phase::Cull);
        self.update_lists(relayout);
        self.lap(Phase::Lists);
        // A list gives the views in a cell their frames as it places the
        // cell, after culling looked: a scroll view made in a cell in this
        // round had no frame then, so what it culls waited, and nothing
        // would look at it again before the next layout or scroll (a row
        // bound as a scroll came to rest kept its scroll views empty).
        // Not while placeholders wait for their layout, as above.
        if std::mem::take(&mut self.cells_framed) && !sized && !self.culling.is_empty() {
            self.sync_culled();
        }
        self.lap(Phase::Cull);
        // Views that waited for the budget, once lists placed their cells
        // (`pace.rs`).
        if !self.pace.waiting.is_empty() {
            self.sync_paced();
        }
        // After every frame of the round: what followers follow is placed.
        self.place_followers(relayout);
        if !self.decorated.is_empty() {
            self.layout_scrollbars();
        }
        if !self.overlay_state.shown_overlays.is_empty() {
            self.place_overlays();
        }
        if !self.fitted_pending.is_empty() {
            self.send_fitted();
        }
        self.lap(Phase::Layout);
        self.flush_input_content_sizes();
        self.flush_text();
        self.lap(Phase::Text);
        // What this turn's status bar settings add up to, once.
        self.sync_status_bars();
        if let Some(config) = self.components.status_bars.take_changed() {
            self.commands
                .push((crate::ROOT_ID, Command::StatusBar(config)));
        }
        self.sync_orientations();
        // Each window's attributes, once per commit.
        self.flush_windows();
        // The components' measurements, with this commit's layout as JS's.
        for (id, answer) in std::mem::take(&mut self.components.measures) {
            answer.borrow_mut().deliver(self.measure(id));
        }
        for (id, answer) in std::mem::take(&mut self.components.scroll_positions) {
            answer.borrow_mut().deliver(self.list_scroll_position(id));
        }
        // And their transitions' time, with this commit's styles.
        for (id, answer) in std::mem::take(&mut self.components.transition_times) {
            answer.borrow_mut().deliver(self.transition_time(id));
        }
        // And their texts, with this commit's.
        for (id, answer) in std::mem::take(&mut self.components.text_contents) {
            answer.borrow_mut().deliver(self.text_content(id));
        }
        // Into the scroll commands of the scroll views around, in place,
        // with this commit's layout and the scrolls of the commands before.
        if self
            .commands
            .iter()
            .any(|(_, c)| matches!(c, Command::Reveal(_)))
        {
            let mut projected = Vec::new();
            for (id, command) in std::mem::take(&mut self.commands) {
                let commands = match command {
                    Command::Reveal(options) => self.reveal_scrolls(id, options, &projected),
                    command => vec![(id, command)],
                };
                for (id, command) in commands {
                    if let Some(to) = self.scrolled_to(id, &command) {
                        projected.push((id, to));
                    }
                    self.commands.push((id, command));
                }
            }
        }
        // Presses a component passes on, onto this commit's layout.
        // An input there takes the focus and the caret instead, as under a
        // pointer: its native view edits the press, not `onPress`.
        for (id, press, answer) in std::mem::take(&mut self.components.presses) {
            let target = self.press_target(id, press.page_position);
            match target {
                Some(PressTarget::Press(node, position)) => {
                    self.events.push(crate::element::JsEvent::Event(
                        node,
                        EventKind::Press,
                        EventPayload::Press(crate::PressEvent { position, ..press }),
                    ));
                }
                Some(PressTarget::Input(node, position)) => {
                    self.commands.push((node, Command::FocusInPlace));
                    self.commands
                        .push((node, Command::SetSelectionAt(position)));
                }
                None => {}
            }
            answer.borrow_mut().deliver(target.is_some());
        }
        // The downloads' listeners as this round's final masks leave them:
        // a web view left with neither of them cancels what it holds, and
        // the cancel commands go out with this batch.
        self.sync_download_listeners();
        self.focus_opened_modals();
        // A focus given back yields to one moved out of the popup anywhere
        // in this commit (in this round, or an earlier one's items),
        // whichever came first: the app's choice outranks a popup's
        // closing. An input made with `autoFocus` moves it too, though it
        // takes the focus as it appears, with no command (#7994); one in
        // another window takes that window's. A move inside the popup (its
        // items' keys typed ahead of the choice) or to a view that is gone
        // does not.
        if let Some((id, from, past)) = self.focus_back.take() {
            let origin = self
                .focus_origins
                .iter()
                .position(|&(to, _)| to == id)
                .map(|i| self.focus_origins.swap_remove(i).1);
            let from = from.and_then(|from| self.key(from).ok());
            let takes = |key: Key| {
                from.is_none_or(|from| !self.is_ancestor(from, key)) && !self.refuses_focus(key)
            };
            let moved_out = |to: NodeId| self.key(to).is_ok_and(takes);
            let window = self.key(id).ok().map(|key| self.window_of(key));
            let appears =
                |key: Key| takes(key) && self.shows_now(key) && window == Some(self.window_of(key));
            let moved = self.commands.iter().any(|(to, c)| {
                matches!(c, Command::Focus | Command::FocusInPlace) && moved_out(*to)
            }) || self.mount.iter().enumerate().any(|(at, m)| match m {
                MountItem::Command {
                    id: to,
                    command: Command::Focus | Command::FocusInPlace,
                } => moved_out(*to),
                m => self
                    .auto_focused_by(m, &self.mount[..at])
                    .is_some_and(appears),
            });
            // A Tab that closed the popup (or left a view unhandled) moves on
            // from `id`, however it opened: the key says where the focus goes.
            if let Some(forward) = past {
                if !moved
                    && let Ok(key) = self.key(id)
                    && let Some(to) = self.tab_neighbor(key, forward, from).or_else(|| {
                        self.focus
                            .is_none_or(|(_, focused)| focused != id)
                            .then_some(id)
                    })
                {
                    self.commands.push((to, Command::Focus));
                }
            } else if !moved {
                match origin {
                    // Opened by the keyboard (or the app after a key): back
                    // to the trigger the keyboard opened it from.
                    None => self.commands.push((id, Command::Focus)),
                    Some(before) if self.press_leaves_focus() => {
                        self.focus_back_to_origin(before, from);
                    }
                    // Elsewhere a press focused the trigger: it takes the
                    // focus back, still the pointer's (Escape closing the
                    // list a click opened leaves the app's Space to it).
                    Some(_) => {
                        self.commands.push((id, Command::Focus));
                        self.pointer_focus_back = Some(id);
                    }
                }
            }
        }
        // On laid out views; dropped for views that were never shown.
        let mut kept = Vec::new();
        // The views a `ScrollBy` of this batch asked something of.
        let mut by_asked: Vec<Key> = Vec::new();
        for (id, mut command) in std::mem::take(&mut self.commands) {
            // Answered here, with this commit's layout (null for views that
            // are gone or not shown).
            if let Command::Measure { call } = command {
                self.answer_measure(id, call);
                continue;
            }
            if let Command::MeasureScrollPosition { call } = command {
                self.answer_scroll_position(id, call);
                continue;
            }
            let Ok(key) = self.key(id) else {
                // A download command to a node that is gone is dropped; its
                // reply timeout settles the session without ever treating
                // silence as the writer having stopped.
                continue;
            };
            // A culled view is made for it.
            if !self.nodes[key as usize].created
                && !self.uncull(key)
                && !(matches!(
                    command,
                    Command::Focus | Command::Blur | Command::AccessibilityFocus
                ) && self.mounted_link(key))
            {
                continue;
            }
            let node = &self.nodes[key as usize];
            if id != crate::ROOT_ID
                && let Some(backend) = &self.window_backend
                && let Command::Desktop(desktop) = &command
                && desktop.is_window_command()
            {
                backend.command(id, desktop);
                continue;
            }
            // A list in its parent's viewport not placed in its view yet
            // keeps its scroll commands for the update that places it.
            if node.list.as_ref().is_some_and(|l| l.parent)
                && matches!(
                    command,
                    Command::ScrollTo { .. }
                        | Command::ScrollToIndex { .. }
                        | Command::ScrollToEnd { .. }
                )
            {
                kept.push((id, command));
                continue;
            }
            // `Image.getSize` / `prefetch` load what the check granted
            // (`Access::media_url`).
            if let Command::ImageInfo { id: request, uri } = &mut command {
                match self.media_source(uri) {
                    Some(granted) => {
                        if let Some(url) = granted {
                            *uri = url.to_string();
                        }
                    }
                    None => {
                        let message = media_not_granted(
                            "Image.getSize / prefetch of",
                            uri,
                            self.base_url.as_deref(),
                        );
                        self.answer_image_info(*request, Err(message.clone()));
                        self.deny(message);
                        continue;
                    }
                }
            }
            // Menu and tray icons load what the check granted
            // (`Access::media_url`), as an `<Image>` does.
            if let Command::Desktop(desktop) = &mut command {
                self.check_menu_icons(desktop);
                if id == crate::ROOT_ID {
                    self.remember_app_menu(desktop);
                }
            }
            if let Command::Notification(crate::notifications::NotificationCommand::Show {
                notification,
                ..
            }) = &mut command
            {
                self.resolve_notification_icon(notification);
            }
            // Lists resolved theirs in `update_lists`; a scroll view can
            // still scroll to its end.
            match &command {
                Command::SetClipboard(_)
                | Command::SetClipboardItem(_)
                | Command::ReadClipboard { .. }
                | Command::SetClipboardImage(_)
                | Command::ReadClipboardImage { .. }
                | Command::ReadClipboardFiles { .. }
                    if !self.access.allows_clipboard() =>
                {
                    if let Command::ReadClipboard { id: request, .. }
                    | Command::ReadClipboardImage { id: request, .. }
                    | Command::ReadClipboardFiles { id: request } = &command
                    {
                        self.answer_clipboard(*request, components::ClipboardAnswer::default());
                    }
                    if matches!(
                        command,
                        Command::SetClipboard(_) | Command::SetClipboardItem(_)
                    ) {
                        self.answer_clipboard_write(crate::element::ClipboardWrite::Failed);
                    }
                    self.deny("the clipboard is not granted: add `\"clipboard\": true` to capabilities in nsh.json".into());
                    continue;
                }
                // A clipboard of the embedder's own answers in place of
                // the platform's.
                Command::SetClipboard(_)
                | Command::SetClipboardItem(_)
                | Command::ReadClipboard { .. }
                | Command::SetClipboardImage(_)
                | Command::ReadClipboardImage { .. }
                | Command::ReadClipboardFiles { .. }
                    if self.clipboard.is_some() =>
                {
                    let clipboard = self.clipboard.clone().expect("a clipboard");
                    match &command {
                        Command::SetClipboard(text) => {
                            clipboard.set_text(Some(text.clone()));
                            self.answer_clipboard_write(crate::element::ClipboardWrite::Written);
                        }
                        Command::SetClipboardItem(item) => {
                            clipboard.set_item(Some(item.clone()));
                            self.answer_clipboard_write(crate::element::ClipboardWrite::Written);
                        }
                        Command::SetClipboardImage(_) => clipboard.set_item(None),
                        Command::ReadClipboard {
                            id: request,
                            has_only,
                        } => {
                            let text = clipboard.text();
                            let answer = components::ClipboardAnswer {
                                has: text.is_some(),
                                text: text.filter(|_| !has_only),
                                ..Default::default()
                            };
                            self.answer_clipboard(*request, answer);
                        }
                        Command::ReadClipboardImage { id: request, .. }
                        | Command::ReadClipboardFiles { id: request } => {
                            self.answer_clipboard(*request, components::ClipboardAnswer::default());
                        }
                        _ => {}
                    }
                    continue;
                }
                // A platform that cannot tell whether the system took a
                // write answers it now; the others report it.
                Command::SetClipboard(_) | Command::SetClipboardItem(_)
                    if !self.components.environment.clipboard_write_result =>
                {
                    self.answer_clipboard_write(crate::element::ClipboardWrite::Requested);
                }
                // Checked before the grants: a host may put the name in a
                // path or a URL, where `user.x/../admin` leaves `user.*`.
                Command::HostCall { name, .. } | Command::HostPost { name, .. } => {
                    if let Some(error) = crate::host_channel::refusal(&self.access, name) {
                        self.deny(error.to_string());
                        if let Command::HostCall { id: call, .. } = command {
                            self.answer_host(call, Err(error));
                        }
                        continue;
                    }
                }
                Command::SendInput(_) if !self.access.allows_web_input() => {
                    self.deny("trusted web view input is not granted: add `\"input\": true` to capabilities.webview in nsh.json".into());
                    continue;
                }
                // As a `src` the capability does not allow: the page is
                // not loaded, so its headers go nowhere.
                Command::Load(load)
                    if !self
                        .access
                        .allows_webview_with(&load.src, self.web_origin(key))
                        && !self.serves_web_url(key, &load.src) =>
                {
                    self.deny(not_granted("the web page", &load.src, "webview.hosts"));
                    continue;
                }
                Command::StatusBar(_) if !self.access.allows_status_bar() => {
                    self.deny("the status bar is not granted: add `\"statusBar\": true` to capabilities in nsh.json".into());
                    continue;
                }
                // A context menu shows in the app's own view, and the
                // windows the app opens are `capabilities.windows`'
                // (`Access::check_window`): neither needs `application`. The
                // main window, the application menu, the tray, global
                // shortcuts and quitting reach past the app's view and do.
                // The core-handled window commands (a window's attributes, a
                // placement, opening one) are checked where they are applied,
                // so that nsh.json's launch attributes reach the main window
                // while the app's own sets need `application`. Fitting a
                // window's content and the standard menus' labels in the
                // app's language are the core's own follow-ups.
                Command::Desktop(desktop)
                    if !self.access.allows_application()
                        && !desktop.is_core_handled()
                        && !matches!(
                            **desktop,
                            crate::desktop::DesktopCommand::PopupMenu { .. }
                                | crate::desktop::DesktopCommand::ClosePopupMenu
                                | crate::desktop::DesktopCommand::SetMenuLabels(_)
                                | crate::desktop::DesktopCommand::Request(
                                    crate::desktop::WindowRequest::SetContentSize { .. }
                                )
                        )
                        && (id == crate::ROOT_ID || !desktop.is_window_command()) =>
                {
                    self.deny("the application (its main window, menu, tray, global shortcuts, quitting and restarting) is not granted: add `\"application\": true` to capabilities in nsh.json".into());
                    continue;
                }
                _ => {}
            }
            let node = &self.nodes[key as usize];
            let id = node.id;
            match command {
                Command::ScrollToEnd { animated } => {
                    let Some((x, y)) = scroll_end_offset(node) else {
                        continue;
                    };
                    command = Command::ScrollTo {
                        x: Points(x),
                        y: Points(y),
                        animated,
                    };
                }
                Command::ScrollToIndex { .. } => continue,
                // The view's own anchoring path (`ask_outer`) moves it:
                // platforms keep a drag or a glide through it and never see
                // the command. A list ignores it: it anchors its own rows.
                Command::ScrollBy { x, y } => {
                    let node = &self.nodes[key as usize];
                    if node.kind == Kind::Scroll
                        && let Some(scroll) = node.scroll.as_ref()
                    {
                        let by = if scroll.horizontal { x.0 } else { y.0 };
                        if by != 0.0 {
                            self.ask_outer(key, None, by);
                            by_asked.push(key);
                        }
                    }
                    continue;
                }
                _ => {}
            }
            // Platforms count the scrolls they applied, in mount order.
            if let Command::ScrollTo { x, y, animated } = command {
                let horizontal = self.nodes[key as usize]
                    .scroll
                    .as_ref()
                    .is_some_and(|s| s.horizontal);
                let to = if horizontal { x.0 } else { y.0 };
                if self.nodes[key as usize].kind == Kind::Scroll {
                    // An edge asked after this app command goes out at the end
                    // of this commit. An app command after the key cancelled it.
                    if !self.nodes[key as usize]
                        .scroll
                        .as_ref()
                        .is_some_and(|s| s.key_target().is_some() && s.asked.is_some())
                    {
                        self.edge_released(key);
                    }
                    // What a `ScrollBy` asked of the view before this command goes
                    // out before it (an edge asked waits for the end of the
                    // commit). A batch without one sends in the order it had.
                    if by_asked.contains(&key)
                        && !self.nodes[key as usize]
                            .scroll
                            .as_ref()
                            .is_some_and(|s| s.asked.is_some_and(|a| a.key))
                    {
                        self.send_outer_scroll(key);
                    }
                    self.scroll_issued(
                        key,
                        PendingScroll::To {
                            offset: to,
                            animated,
                        },
                    );
                    let node = &mut self.nodes[key as usize];
                    let ends = node.events.contains(EventKind::ScrollEnd);
                    if let Some(scroll) = node.scroll.as_mut() {
                        scroll.target = Some((scroll.issued, (x.0, y.0)));
                        scroll.landing = ends
                            .then(|| Box::new(parent_viewport::Landing::new(scroll.issued, to)));
                    }
                } else if let Some(list) = self.nodes[key as usize].list.as_mut()
                    && !list.parent
                {
                    list.issue_scroll_to(to, animated);
                }
            }
            self.mount.push(MountItem::Command { id, command });
        }
        self.commands.append(&mut kept);
        self.lap(Phase::Commands);
    }

    // Inline links have no native view; their containing text publishes
    // their node IDs as focus targets.
    fn mounted_link(&self, key: Key) -> bool {
        let span = &self.nodes[key as usize];
        if !span.inline || span.kind != Kind::Text {
            return false;
        }
        let mut parent = span.parent;
        while parent != NO_KEY {
            let block = &self.nodes[parent as usize];
            if !block.inline {
                return block.created
                    && block.kind == Kind::Text
                    && block
                        .layout
                        .and_then(|layout| self.layout.get_node_context(layout))
                        .is_some_and(|cx| {
                            matches!(
                                cx,
                                LeafContext::Text(cx)
                                    if cx
                                        .text
                                        .links
                                        .iter()
                                        .any(|link| link.node == span.id && link.start < link.end)
                            )
                        });
            }
            parent = block.parent;
        }
        false
    }
}
