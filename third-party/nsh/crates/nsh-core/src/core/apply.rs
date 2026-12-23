//! Applying batches of operations from JS and Rust.

use super::*;

impl<M: TextEngine> Core<M> {
    /// Applies one op from JS.
    pub fn apply(&mut self, op: Op) -> Result<(), ApplyError> {
        self.work.ops += 1;
        if let Op::CreateTemplate { id, template } = op {
            return self.create_template(id, &template);
        }
        self.apply_js(op)
    }

    /// Creates an instance of `template` rooted at `id`
    /// ([`Op::CreateTemplate`]): applies the ops it stands for as JS's
    /// own (a component may take them), each as if JS had sent it, so the
    /// subtree is the one those ops make. Every op applies up to a fatal
    /// failure, which is returned; else the first failure is.
    pub(super) fn create_template(
        &mut self,
        id: NodeId,
        template: &crate::Template,
    ) -> Result<(), ApplyError> {
        let mut result: Result<(), ApplyError> = Ok(());
        let fits = template.for_each_op(id, |op| {
            // As with ops sent one by one, none applies past a fatal error.
            if result.as_ref().is_err_and(ApplyError::is_fatal) {
                return;
            }
            if let Err(e) = self.apply_js(op)
                && (result.is_ok() || e.is_fatal())
            {
                result = Err(e);
            }
        });
        if !fits {
            return Err(ApplyError::IdOutOfRange(id));
        }
        result
    }

    /// Applies one op from JS (no template).
    pub(super) fn apply_js(&mut self, op: Op) -> Result<(), ApplyError> {
        if !self.detached_parents.is_empty()
            && !matches!(
                op,
                Op::Remove { .. } | Op::Release { .. } | Op::Create { .. } | Op::CreateText { .. }
            )
        {
            self.flush_detached_all();
        }
        let _entered = self.components.runtime.enter();
        // Ops on a component's host go to its component, calls of a UI
        // set's modules to the module; the components learn whether JS
        // listens to the back button and JS's shortcuts even before one
        // mounts, so a component's own join them rather than replace them.
        if self.components.instances.is_empty()
            && !matches!(
                op,
                Op::Command {
                    command: Command::Native { .. },
                    ..
                } | Op::Listen {
                    id: ROOT_ID,
                    event: EventKind::BackPress | EventKind::BackProgress | EventKind::KeyCommand,
                    ..
                } | Op::SetProp {
                    id: ROOT_ID,
                    prop: Prop::Keymap(_),
                }
            )
        {
            return self.apply_op(op);
        }
        // JS moves a node by inserting it elsewhere: the host it was a
        // child of hears it leave first, as if JS had removed it (#5306).
        let tracked = match op {
            Op::Insert { parent, child, .. } => {
                if let Some(&host) = self.components.js_child_hosts.get(&child)
                    && host != parent
                {
                    self.components.js_child_hosts.remove(&child);
                    if self
                        .components
                        .instances
                        .get(&host)
                        .is_some_and(|inst| inst.js_children.contains(&child))
                    {
                        self.intercept(Op::Remove {
                            parent: host,
                            child,
                        })?;
                    }
                }
                self.is_host(parent).then_some((parent, child))
            }
            Op::Remove { parent, child } => {
                if !self.components.js_child_hosts.is_empty()
                    && self.components.js_child_hosts.get(&child) == Some(&parent)
                {
                    self.components.js_child_hosts.remove(&child);
                }
                None
            }
            Op::Release { id } => {
                if !self.components.js_child_hosts.is_empty() {
                    self.components.js_child_hosts.remove(&id);
                }
                if !self.components.left_each.is_empty() {
                    self.components.left_each.remove(&id);
                }
                None
            }
            _ => None,
        };
        let applied = match self.intercept(op)? {
            Some(op) => self.apply_op(op),
            None => Ok(()),
        };
        if let Some((host, child)) = tracked
            && self
                .components
                .instances
                .get(&host)
                .is_some_and(|inst| inst.js_children.contains(&child))
        {
            self.components.js_child_hosts.insert(child, host);
        }
        applied
    }

    /// Applies one op as is (also for the nodes components expand).
    pub(super) fn apply_op(&mut self, op: Op) -> Result<(), ApplyError> {
        // A drawing its canvas shows already (a component recording the
        // same drawing again, an app drawing the same again) changes
        // nothing, so nothing below runs for it.
        let op = match op {
            Op::Draw { id, drawing } => match self.changed_drawing(id, drawing) {
                Some(drawing) => Op::Draw { id, drawing },
                None => return Ok(()),
            },
            op => op,
        };
        if !self.detached_parents.is_empty()
            && !matches!(
                op,
                Op::Remove { .. } | Op::Release { .. } | Op::Create { .. } | Op::CreateText { .. }
            )
        {
            self.flush_detached_all();
        }
        self.cull_epoch += 1;
        if !self.runs.is_empty()
            && let Op::Evaluate { id, .. }
            | Op::Draw { id, .. }
            | Op::SetStyle { id, .. }
            | Op::SetProp { id, .. }
            | Op::Listen { id, .. }
            | Op::Placeholder { id }
            | Op::Command { id, .. } = op
        {
            self.materialize_run(id)?;
        }
        match op {
            Op::Evaluate {
                id,
                call,
                script,
                timeout,
            } => {
                self.start_js_web_evaluation(id, call, script, timeout);
                Ok(())
            }
            Op::RenderCanvas { call, request } => {
                self.start_js_canvas_render(call, *request);
                Ok(())
            }
            Op::Rust(op) => {
                self.run_rust(op);
                Ok(())
            }
            Op::Create { id, tag } => self.create(id, tag),
            Op::CreateTemplate { id, template } => self.create_template(id, &template),
            Op::CreateText { id, text } => {
                let idx = id as usize;
                if self.slots.contains(idx) || self.runs.contains_key(&id) {
                    return Err(ApplyError::DuplicateNode(id));
                }
                self.check_id_range(id)?;
                if self.fold_runs {
                    if self.nodes.len().saturating_add(self.runs.len()) >= self.max_nodes {
                        return Err(ApplyError::TooManyNodes(self.max_nodes));
                    }
                    self.runs.insert(
                        id,
                        Run {
                            text,
                            block: NO_KEY,
                        },
                    );
                    self.admitted_id_extent = self.admitted_id_extent.max(idx.saturating_add(1));
                    return Ok(());
                }
                let key = self.alloc(id, Kind::RawText)?;
                self.nodes[key as usize].text = text;
                Ok(())
            }
            Op::SetText { id, text } => {
                if let Some(run) = self.runs.get_mut(&id) {
                    if run.text != text {
                        run.text = text;
                        let block = run.block;
                        if block != NO_KEY {
                            self.mark_text_block(block);
                        }
                    }
                    return Ok(());
                }
                let key = self.key(id)?;
                let node = &mut self.nodes[key as usize];
                if node.text != text {
                    node.text = text;
                    if node.inline {
                        self.mark_text_block(key);
                    }
                }
                Ok(())
            }
            Op::SetStyle { id, style, patch } => self.set_inline_style(id, style, patch),
            Op::SetProp { id, prop } => {
                let role = matches!(
                    prop,
                    Prop::Accessibility(
                        AccessibilityProp::Role(_)
                            | AccessibilityProp::Label(_)
                            | AccessibilityProp::State(_)
                    ) | Prop::Scrollbar(_)
                        | Prop::Horizontal(_)
                );
                let result = self.set_prop(id, prop);
                if role && let Ok(key) = self.key(id) {
                    self.sync_grid_role(key);
                }
                result
            }
            Op::SetListened { host, listened } => {
                self.components.runtime.set_listened(host, listened);
                Ok(())
            }
            Op::Listen { id, event, enabled } => {
                let key = self.key(id)?;
                let node = &mut self.nodes[key as usize];
                let before = node.events;
                node.events.set(event, enabled);
                if PRESSES.contains(&event) || HANDLED.contains(&event) {
                    self.sync_grid_role(key);
                }
                if event == EventKind::Layout && enabled && !before.contains(event) {
                    self.report_frame(key);
                }
                if event == EventKind::Drop && enabled != before.contains(event) {
                    self.drop_listened(id, enabled);
                }
                if event == EventKind::ContentSizeChange {
                    let node = &mut self.nodes[key as usize];
                    if enabled && !before.contains(event) {
                        if node.list.as_ref().and_then(|l| l.content_size).is_some() {
                            let id = node.id;
                            if !self.list_content_changed.contains(&id) {
                                self.list_content_changed.push(id);
                            }
                        }
                    } else if !enabled
                        && before.contains(event)
                        && let Some(list) = node.list.as_mut()
                    {
                        list.reported_content_size = None;
                    }
                }
                let node = &self.nodes[key as usize];
                let key_events = matches!(event, EventKind::KeyDown | EventKind::KeyUp);
                if node.events != before {
                    let relink = node.inline && (pressable(before) || pressable(node.events));
                    let overlay_listeners = node.is_overlay()
                        && matches!(event, EventKind::PressOutside | EventKind::Cancel);
                    self.mark(key, dirty::EVENTS);
                    if overlay_listeners {
                        self.dirty_overlay_watch();
                    }
                    if key_events {
                        self.key_ancestry_dirty = true;
                    }
                    // Pressable spans are part of their block's text.
                    if relink {
                        self.mark_text_block(key);
                    }
                }
                // A list in its parent's viewport scrolls with the view
                // around it: its own scroll events never come.
                if enabled
                    && matches!(
                        event,
                        EventKind::Scroll
                            | EventKind::Refresh
                            | EventKind::ScrollEnd
                            | EventKind::ScrollDragStart
                            | EventKind::ScrollDragEnd
                            | EventKind::MomentumStart
                            | EventKind::MomentumEnd
                    )
                    && self.nodes[key as usize]
                        .list
                        .as_ref()
                        .is_some_and(|l| l.parent)
                {
                    self.warn_ignored(key);
                }
                Ok(())
            }
            Op::Insert {
                parent,
                child,
                before,
            } => {
                self.insert(parent, child, before)?;
                self.warn_misplaced_page(parent, child);
                // Its corners follow its new parent's.
                if let Ok(key) = self.key(child)
                    && self.nodes[key as usize].rare().parent_corners
                {
                    self.mark(key, dirty::VIEW);
                }
                Ok(())
            }
            Op::Remove { parent, child } => {
                let parent = self.key(parent)?;
                if let Some(run) = self.runs.get(&child) {
                    if run.block != parent {
                        return Err(ApplyError::NotAChild(child));
                    }
                    self.unfold_run(child);
                    return Ok(());
                }
                let child = self.key(child)?;
                if self.nodes[child as usize].parent != parent {
                    return Err(ApplyError::NotAChild(self.nodes[child as usize].id));
                }
                self.detach(child);
                Ok(())
            }
            Op::Release { id } => self.release(id),
            Op::Placeholder { id } => {
                let key = self.key(id)?;
                self.placeholder(key);
                Ok(())
            }
            Op::Animation(op) => {
                // A view culled for where its transform may take it may
                // reach further now (`cull.rs`).
                if self.reach.apply(&op) && !self.culling.is_empty() {
                    self.cull_dirty = true;
                }
                self.mount.push(MountItem::Animation(op));
                Ok(())
            }
            Op::Draw { id, drawing } => {
                // Checked and compared by `Self::changed_drawing`.
                let key = self.key(id)?;
                if self.nodes[key as usize].kind != Kind::Canvas {
                    return Ok(());
                }
                let node = &mut self.nodes[key as usize];
                let slots_changed = node
                    .rare()
                    .drawing
                    .as_ref()
                    .map_or(!drawing.slots.is_empty(), |d| d.slots != drawing.slots);
                // An empty drawing on a canvas that has drawn nothing shows
                // nothing new (a component's canvas before its first layout).
                if node.rare().drawing.is_none()
                    && drawing.ops.is_empty()
                    && drawing.nodes.is_empty()
                {
                    return Ok(());
                }
                // Whether the view draws its background (it does not where
                // the drawing fills with it).
                let background_moved = node
                    .rare()
                    .drawing
                    .as_ref()
                    .is_some_and(|d| d.paints_background())
                    != drawing.paints_background();
                // A drawing fitting a view box lays its canvas out at its
                // natural size, as an image.
                let natural = drawing.fit().map(|fit| fit.size);
                if node
                    .rare()
                    .drawing
                    .as_ref()
                    .and_then(|d| d.fit())
                    .map(|fit| fit.size)
                    != natural
                    && let Some(layout) = node.layout
                {
                    self.layout
                        .set_node_context(layout, natural.map(|n| LeafContext::Image(Some(n))));
                    self.layout.mark_dirty(layout);
                    self.needs_layout = true;
                }
                let node = &mut self.nodes[key as usize];
                node.set_rare(Some(drawing), |r| &mut r.drawing);
                let flags = dirty::CANVAS
                    | if slots_changed { dirty::ANIMATION } else { 0 }
                    | if background_moved { dirty::VIEW } else { 0 };
                self.mark(key, flags);
                Ok(())
            }
            Op::Command {
                id: crate::ROOT_ID,
                command: Command::LayoutAnimation(animation),
            } => {
                self.layout_animation = Some(animation);
                Ok(())
            }
            // Sent to a node: the frames its change moves.
            Op::Command {
                id,
                command: Command::LayoutAnimation(animation),
            } => {
                self.key(id)?;
                if let Some(transition) = animation.update {
                    self.scope_layout_animation(id, transition);
                }
                Ok(())
            }
            Op::Command {
                id: crate::ROOT_ID,
                command: Command::SetStatusBar(patch),
            } => {
                self.components.status_bars.set_base(patch);
                Ok(())
            }
            // A responder stays pressed even when native scrolling is allowed.
            Op::Command {
                id,
                command: Command::SetJsResponder { block },
            } => {
                self.key(id)?;
                self.hold_pressed(touch::Side::Js, Some(id));
                self.block_native(touch::Side::Js, block.then_some(id));
                Ok(())
            }
            Op::Command {
                id,
                command: Command::CancelPress,
            } => {
                self.key(id)?;
                self.cancel_press(id);
                Ok(())
            }
            Op::Command {
                command: Command::ClearJsResponder,
                ..
            } => {
                self.hold_pressed(touch::Side::Js, None);
                self.block_native(touch::Side::Js, None);
                Ok(())
            }
            // A released node: no layout, but the call is answered.
            Op::Command {
                id,
                command: Command::Measure { call },
            } if self.key(id).is_err() => {
                self.answer_measure(id, call);
                Ok(())
            }
            Op::Command {
                id,
                command: Command::MeasureScrollPosition { call },
            } if self.key(id).is_err() => {
                self.answer_scroll_position(id, call);
                Ok(())
            }
            // A window's attributes go into its record, sent once per
            // commit; opening one is checked and resolved here.
            Op::Command {
                id,
                command: Command::Desktop(desktop),
            } if desktop.is_core_handled() => {
                self.key(id)?;
                self.window_command(id, *desktop, false);
                Ok(())
            }
            Op::Command { id, command } => {
                let key = self.key(id)?;
                if matches!(
                    command,
                    Command::ScrollTo { .. }
                        | Command::ScrollToEnd { .. }
                        | Command::ScrollToIndex { .. }
                        | Command::ZoomTo { .. }
                ) {
                    let view = self.nodes[key as usize]
                        .list
                        .as_ref()
                        .and_then(|l| l.outer)
                        .map_or(key, |outer| outer.view);
                    self.cancel_key_edge(view);
                }
                self.commands.push((id, command));
                Ok(())
            }
        }
    }
}
