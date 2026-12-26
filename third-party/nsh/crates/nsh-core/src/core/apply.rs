//! Applying batches of operations from JS and Rust.

use super::*;

/// Where in an op queue each run of one component's props begins and ends:
/// the ops one element update wrote together, as only the writer knows
/// ([`Core::apply_run`] applies a run in one batch). A host records them as
/// it queues ops: `begin` when an update starts, `end` when it ends, and
/// hands them over with the ops (`take`).
#[doc(hidden)]
#[derive(Default)]
pub struct PropRuns {
    /// The runs that ended, sorted, never overlapping, two ops or more.
    runs: Vec<std::ops::Range<usize>>,
    /// Where the runs that have not ended began; the innermost is last.
    open: Vec<usize>,
}

/// What a host hands over when its queue is drained: the ops, and where in
/// `ops` each run of one component's props begins and ends (what one element
/// update wrote).
#[derive(Default)]
pub struct TakenOps {
    /// The ops, in the order they were queued.
    pub ops: Vec<Op>,
    /// Ranges of `ops`, sorted and never overlapping, two ops or more each.
    pub runs: Vec<std::ops::Range<usize>>,
}

impl PropRuns {
    /// An update starts with `queued` ops in the queue.
    pub fn begin(&mut self, queued: usize) {
        self.open.push(queued);
    }

    /// The innermost update ends with `queued` ops in the queue: the ops
    /// since its start are a run. A run inside it (a getter that updated a
    /// component) is part of it.
    pub fn end(&mut self, queued: usize) {
        let Some(start) = self.open.pop() else {
            return;
        };
        if queued < start + 2 {
            return;
        }
        while self.runs.last().is_some_and(|last| last.start >= start) {
            self.runs.pop();
        }
        self.runs.push(start..queued);
    }

    /// The queue was emptied into a vector that held `base` ops: appends the
    /// ended runs to `out`, moved to that vector's positions. An update
    /// still open goes on from the start of the new queue, as its ops before
    /// the take are no longer here.
    pub fn take(&mut self, base: usize, out: &mut Vec<std::ops::Range<usize>>) {
        out.extend(self.runs.drain(..).map(|r| base + r.start..base + r.end));
        self.open.fill(0);
    }

    /// The queue was emptied and the runs are not wanted.
    pub fn forget(&mut self) {
        self.runs.clear();
        self.open.fill(0);
    }
}

impl<M: TextEngine> Core<M> {
    /// Applies one op from JS.
    pub fn apply(&mut self, op: Op) -> Result<(), ApplyError> {
        self.work.ops += 1;
        if let Op::CreateTemplate { id, template } = op {
            return self.create_template(id, &template);
        }
        self.apply_js(op)
    }

    /// Applies `op` and up to `run` following ops of the same Rust-prop node
    /// in one reactive batch.
    #[doc(hidden)]
    pub fn apply_run<I: Iterator<Item = Op>>(
        &mut self,
        op: Op,
        ops: &mut std::iter::Peekable<I>,
        run: usize,
    ) -> Result<(), ApplyError> {
        // `run` is how many of the ops after `op` the sender wrote as one:
        // JS's props one element update changes. Only the sender knows where
        // one update ends, so the ops of two updates are never one run. A call
        // of the component's methods is not a prop and ends the run, so it
        // still acts on what the props before it wrote.
        //
        // What changes for a component that reads each prop in its own effect:
        // no effect runs between two props of the run, so an effect that writes
        // a signal (`x`) which a third effect reads no longer runs that third
        // effect before the next prop's effect: it runs in the round after the
        // effects the run queued. Each effect still runs once; a component
        // event emitted from them can come in the other order.
        let Some(id) = rust_prop_node(&op) else {
            return self.apply(op);
        };
        let joins = |next: &Op| rust_prop_node(next) == Some(id);
        if run == 0 || !ops.peek().is_some_and(joins) {
            return self.apply(op);
        }
        let _entered = self.components.runtime.enter();
        crate::element::batch(|| {
            self.apply(op)?;
            for _ in 0..run {
                let Some(next) = ops.next_if(joins) else {
                    break;
                };
                self.apply(next)?;
            }
            Ok(())
        })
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
            Op::TakeHotUpdates => {
                self.hot_updates = true;
                Ok(())
            }
            Op::HotUpdate => {
                self.note_hot_focus();
                Ok(())
            }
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
                self.sync_canvas_natural_size(key, &drawing);
                let node = &mut self.nodes[key as usize];
                let font_sized = node.rare().canvas_font_size.is_some();
                node.set_rare(Some(drawing), |r| &mut r.drawing);
                if font_sized {
                    self.font_sized_pending.push(key);
                }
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
                #[cfg(not(target_arch = "wasm32"))]
                if self.hold_seek(key, &command) {
                    return Ok(());
                }
                self.commands.push((id, command));
                Ok(())
            }
        }
    }
}

/// The node whose Rust prop `op` sets.
fn rust_prop_node(op: &Op) -> Option<NodeId> {
    match op {
        Op::SetProp {
            id,
            prop: Prop::RustProp(..),
        } => Some(*id),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::PropRuns;

    /// The runs `take` hands over, as (start, end).
    fn taken(runs: &mut PropRuns, base: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        runs.take(base, &mut out);
        out.into_iter().map(|r| (r.start, r.end)).collect()
    }

    #[test]
    fn an_update_of_two_ops_or_more_is_a_run_and_one_op_is_not() {
        let mut runs = PropRuns::default();
        runs.begin(0);
        runs.end(1);
        runs.begin(1);
        runs.end(4);
        assert_eq!(taken(&mut runs, 10), [(11, 14)]);
    }

    #[test]
    fn an_update_inside_an_update_is_part_of_it() {
        let mut runs = PropRuns::default();
        runs.begin(2);
        runs.begin(3);
        runs.end(6);
        runs.end(8);
        assert_eq!(taken(&mut runs, 0), [(2, 8)]);
    }

    #[test]
    fn a_take_in_an_open_update_moves_its_start_to_the_new_queue() {
        let mut runs = PropRuns::default();
        runs.begin(5);
        runs.begin(7);
        // The queue held 9 ops and a host callback took them.
        assert_eq!(taken(&mut runs, 0), []);
        runs.end(1);
        runs.end(3);
        assert_eq!(taken(&mut runs, 0), [(0, 3)]);
    }

    #[test]
    fn forget_drops_the_runs_and_moves_the_open_starts_too() {
        let mut runs = PropRuns::default();
        runs.begin(0);
        runs.begin(1);
        runs.end(3);
        runs.forget();
        runs.end(4);
        assert_eq!(taken(&mut runs, 0), [(0, 4)]);
    }
}
