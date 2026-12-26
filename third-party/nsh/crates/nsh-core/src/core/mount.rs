//! Mounting and dirty marks.

use super::*;

impl<M: TextEngine> Core<M> {
    /// Moves `key` (and its subtree) into or out of an inline context.
    pub(super) fn set_inline(&mut self, key: Key, inline: bool) {
        let merge_paint_spans = self.merge_paint_spans();
        let node = &mut self.nodes[key as usize];
        if node.inline == inline {
            return;
        }
        node.inline = inline;
        if node.kind == Kind::Text {
            if inline {
                // Block -> span: spans have no layout node or native view; the
                // span keeps the style for when it is a block again.
                if let Some(l) = node.layout.take() {
                    if node.rare().base_layout.is_none() {
                        node.rare_mut().base_layout = Some(Box::new(self.layout.style(l).clone()));
                    }
                    Self::remove_layout(&mut self.layout, &mut self.source_texts, key, l);
                }
                if node.created {
                    node.created = false;
                    self.mount.push(MountItem::Delete { id: node.id });
                }
                // Its attachments now belong to the block around it, which
                // takes them as new; kept here they would mark a block that
                // is never built again.
                if let Some(rare) = node.rare.as_deref_mut() {
                    rare.attached.clear();
                }
                self.attachment_blocks.retain(|&k| k != key);
            } else {
                // A fixed text keeps its style: the layout node takes it with
                // the position it is fixed at ([`Self::sync_layout_style`]).
                let style = if node.fixed_view {
                    node.rare().base_layout.as_deref().cloned()
                } else {
                    node.rare
                        .as_deref_mut()
                        .and_then(|r| r.base_layout.take())
                        .map(|b| *b)
                }
                .unwrap_or_default();
                let cx = LeafContext::Text(Box::new(TextContext::new_for(
                    Arc::default(),
                    merge_paint_spans,
                )));
                let layout = self.layout.new_leaf_with_context(style, cx);
                self.layout.set_tag(layout, key);
                node.layout = Some(layout);
                self.mark(key, dirty::TEXT_BUILD);
            }
            self.invalidate_parent_column(key);
            self.font_sized_changed(key);
        }
        self.sync_reclaim_self(key);
        // Other elements inside text are not supported; they are ignored. A
        // watched span changing its inline context can change the block that
        // listens for its hint.
        let node = &self.nodes[key as usize];
        let id = node.id;
        if node.subtree_overlays > 0 || node.overlay_watched & overlay::watch::HINT != 0 {
            self.dirty_overlay_hints();
        }
        self.note_explicit_anchor_id(id, false);
    }

    /// Creates the native views of `key`'s subtree if needed, wiring up the
    /// children in order.
    pub(super) fn ensure_created(&mut self, key: Key) {
        let has_attachments = self.attachment_blocks.contains(&key);
        let node = &mut self.nodes[key as usize];
        if node.created || node.layout.is_none() {
            return;
        }
        let was_opaque_overlay = node.is_overlay();
        let (parent, u, n) = (
            node.parent,
            node.unreclaimable_count as i32,
            node.reclaim_nodes as i32,
        );
        node.created = true;
        self.pace.made += 1;
        if !self.cull_walking {
            self.cull_epoch += 1;
            self.invalidate_parent_column(key);
        }
        if was_opaque_overlay {
            if parent != NO_KEY {
                self.adjust_reclaim_ancestors(parent, u, n);
            }
            self.reclaim_epoch = self.reclaim_epoch.wrapping_add(1);
        }
        // The frame walk skipped this child when it measured its parent's
        // hit area. It may never walk that parent again.
        if self.nodes[key as usize].culled {
            self.queue_parent_overflow(key);
        }
        let node = &mut self.nodes[key as usize];
        // The frame it was given while culled, its view's first.
        let culled_frame = std::mem::take(&mut node.culled)
            .then_some(node.frame)
            .filter(|f| !f.origin.x.0.is_nan());
        self.tree_order_changed |= self.track_tree_order;
        self.tab_places_stale = true;
        if node.kind == Kind::Modal {
            self.modals_opened.push((key, node.id));
        }
        if node.kind == Kind::Text {
            self.measure_for_real(key);
        }
        // A follower made after layout (it waited, culled or paced) took the
        // frame layout gave it, and no walk of `emit_frames_in` told
        // `laid_follower` of it, so `place_follower` has nothing to place:
        // lay it out again, which does.
        if culled_frame.is_some()
            && self.nodes[key as usize].rare().follow.is_some()
            && let Some(layout) = self.nodes[key as usize].layout
        {
            self.layout.mark_dirty(layout);
            self.needs_layout = true;
        }
        let node = &mut self.nodes[key as usize];
        if let Some(scroll) = node.scroll.as_mut() {
            scroll.content = None;
            // Sticky ranges computed while culled have not reached a
            // native view yet. Send them once this view is made.
            if !scroll.view_sticky.is_empty() {
                self.sticky_views.push(key);
            }
            // The new native view counts the core's scrolls from zero.
            scroll.issued = 0;
            scroll.target = None;
            scroll.landing = None;
            scroll.pending.clear();
        }
        // A list in its parent's viewport is a plain view clipping its
        // cells.
        let parent_list = node.list.as_ref().is_some_and(|l| l.parent);
        let id = node.id;
        let kind = node.kind;
        let keep_emitted = culled_frame.is_some()
            && node.emitted.is_some()
            && !matches!(kind, Kind::Input | Kind::Scroll)
            && node.rare().follow.is_none()
            && self.layout.grid().is_none();
        let mut flags = self.mount_state_inner(key, keep_emitted);
        let node = &mut self.nodes[key as usize];
        if kind == Kind::Text && has_attachments {
            // Its attachments' views go inside the new view.
            if let Some(rare) = node.rare.as_deref_mut() {
                rare.attached.clear();
            }
            flags |= dirty::TEXT_BUILD;
        }
        self.mount.push(MountItem::Create {
            id,
            kind: if parent_list {
                ViewKind::View
            } else {
                kind.view_kind()
            },
        });
        if let Some(component) = self.nodes[key as usize]
            .rare
            .as_deref_mut()
            .and_then(|r| r.component.as_mut())
        {
            // Unnamed, it is named later in this commit (`set_prop`), or
            // never: the flush of its props says which.
            if let Some(name) = &component.name {
                self.mount.push(MountItem::Component {
                    id,
                    name: name.clone(),
                });
            }
            // A GPU view's renderer, before its props (set later, it is
            // sent then).
            if let Some(source) = &component.source {
                self.mount.push(MountItem::GpuView {
                    id,
                    source: Some(source.clone()),
                });
            }
        }
        if let Some(item) = self.creation_tracking(key) {
            self.mount.push(item);
        }
        if let Some(frame) = culled_frame {
            if !keep_emitted {
                self.nodes[key as usize].frame = frame;
                if self.nodes[key as usize]
                    .view_style
                    .transform
                    .has_fractions()
                {
                    self.sync_reclaim_self(key);
                }
            }
            self.mount.push(MountItem::Frame { id, frame });
            // And its content size, before any scroll it is made for: the
            // platform clamps a scroll to the content it knows.
            let content = self.nodes[key as usize]
                .scroll
                .as_mut()
                .and_then(|s| s.culled_content.take());
            if let Some(size) = content {
                self.set_scroll_content(key, size);
            }
            // And its behavior, before any zoom it is made for: the
            // platforms make it zoomable from its zoom limits and drop a
            // zoom to a view that does not zoom. Marked, it would go out
            // with the next round's flush, after this round's commands.
            if flags & dirty::SCROLL_BEHAVIOR != 0
                && let Some(scroll) = &self.nodes[key as usize].scroll
            {
                self.mount.push(MountItem::ScrollBehavior {
                    id,
                    behavior: Box::new(scroll.behavior.clone()),
                });
                flags &= !dirty::SCROLL_BEHAVIOR;
            }
            if kind == Kind::Canvas
                && self.nodes[key as usize]
                    .rare()
                    .drawing
                    .as_ref()
                    .is_some_and(|d| d.fit().is_some())
            {
                self.fitted_pending.push(key);
            }
            // Beside its frame, an input takes its content box from the
            // layout and a scroll view its extent; made after it was laid
            // out, nothing lays it out again to send them.
            if matches!(kind, Kind::Input | Kind::Scroll) {
                self.emit_frames(key);
            }
        }
        let projected = self.nodes[key as usize].projected;
        if self.mount_projected && projected != 0 {
            self.mount.push(MountItem::ProjectStates {
                id,
                states: projected,
            });
        }
        self.mark(key, flags);
        // What the listeners are built from may be in it (a link a hint's
        // anchor is in); they are built from the overlays in the view.
        self.note_explicit_anchor_id(id, false);
        // The overlays its view hosts now (in it, or in its spans).
        self.queue_overlays_in(key, false);
        if !kind.is_container() {
            return;
        }
        // Bottom to top: by `zIndex`, then in order.
        self.flush_detached_node(key);
        let has_ranked = self.nodes[key as usize].has_ranked_children();
        let children = std::mem::take(&mut self.nodes[key as usize].children);
        // Children far down a scroll view's content wait (`cull.rs`).
        let scope = self.cull_scope(key);
        let mut created_end = 0u32;
        if !has_ranked {
            for (idx, &child) in children.iter().enumerate() {
                let c = &self.nodes[child as usize];
                if c.layout.is_some() && !c.is_overlay() && !self.hold_back(scope, child) {
                    self.ensure_created(child);
                    if self.nodes[child as usize].created {
                        created_end = idx as u32 + 1;
                    }
                    if self.hold_hidden_modal(child) {
                        continue;
                    }
                    let child_id = self.nodes[child as usize].id;
                    self.mount.push(MountItem::Insert {
                        parent: id,
                        child: child_id,
                        before: None,
                    });
                }
            }
        } else {
            let mut ordered: Vec<(usize, Key)> = children.iter().copied().enumerate().collect();
            ordered.sort_by_key(|&(_, c)| self.nodes[c as usize].stack_rank());
            for (idx, child) in ordered {
                let c = &self.nodes[child as usize];
                if c.layout.is_some() && !c.is_overlay() && !self.hold_back(scope, child) {
                    self.ensure_created(child);
                    let c = &self.nodes[child as usize];
                    if c.created && c.stack_rank() == (0, false) {
                        created_end = created_end.max(idx as u32 + 1);
                    }
                    if self.hold_hidden_modal(child) {
                        continue;
                    }
                    let child_id = self.nodes[child as usize].id;
                    self.mount.push(MountItem::Insert {
                        parent: id,
                        child: child_id,
                        before: None,
                    });
                }
            }
        }
        let node = &mut self.nodes[key as usize];
        node.children = children;
        node.created_end = created_end;
    }

    /// Resets what `key`'s native view was last sent and returns what a new
    /// view needs: a new view has the default style and no listeners.
    pub(super) fn mount_state(&mut self, key: Key) -> u32 {
        self.mount_state_inner(key, false)
    }

    /// [`Self::mount_state`], optionally preserving `frame`, `emitted`, and
    /// clean layout staleness when `ensure_created` immediately emits the
    /// already-computed `culled_frame`.
    fn mount_state_inner(&mut self, key: Key, keep_emitted: bool) -> u32 {
        let node = &mut self.nodes[key as usize];
        let kind = node.kind;
        if !keep_emitted {
            let has_fractions = node.view_style.transform.has_fractions();
            node.frame = Bounds::UNSET;
            node.emitted = None;
            if has_fractions {
                self.sync_reclaim_self(key);
            }
            let node = &self.nodes[key as usize];
            if let Some(layout) = node.layout {
                self.layout.mark_stale(layout);
            }
        }
        let displays_none = !self.nodes[key as usize].is_overlay()
            && self.nodes[key as usize]
                .layout
                .is_some_and(|l| self.layout.style(l).display == taffy::Display::None);
        let node = &mut self.nodes[key as usize];
        // A list in its parent's viewport is a plain view clipping its
        // cells (`Node::mounted_view_style`), with no scroll view's config.
        let parent_list = node.list.as_ref().is_some_and(|l| l.parent);
        let mut flags = 0;
        if !node.view_style.is_default()
            || node.rare().elevation != Points::ZERO
            || node.rare().backdrop_material != crate::BackdropMaterial::default()
            || node.rare().macos_backdrop.is_some()
            || node.rare().windows_backdrop.is_some()
            || parent_list
            || node.spare
            || node.hidden_in_text
            || displays_none
            || (kind == Kind::Text && node.inherits.color_transition.is_some())
        {
            flags |= dirty::VIEW;
        }
        if !node.mounted_events().is_empty() {
            flags |= dirty::EVENTS;
        }
        if kind == Kind::Text {
            flags |= dirty::TEXT_MOUNT;
        }
        if node
            .rare()
            .image
            .as_ref()
            .is_some_and(|i| i.source.is_some())
        {
            flags |= dirty::IMAGE;
        }
        if let Some(scroll) = &node.scroll
            && !parent_list
        {
            flags |= dirty::SCROLL;
            if scroll.behavior != ScrollBehavior::default() {
                flags |= dirty::SCROLL_BEHAVIOR;
            }
            if scroll.refreshing {
                flags |= dirty::REFRESHING;
            }
        }
        if !node.rare().animated.is_empty()
            || node
                .rare()
                .drawing
                .as_ref()
                .is_some_and(|d| !d.slots.is_empty())
            || node
                .rare()
                .component
                .as_ref()
                .is_some_and(|c| !c.slots.is_empty())
            || node
                .rare()
                .shader
                .as_ref()
                .and_then(|s| s.layer.as_ref())
                .is_some_and(|l| !l.nodes.is_empty())
        {
            flags |= dirty::ANIMATION;
        }
        if node.rare().drawing.is_some() {
            flags |= dirty::CANVAS;
        }
        if node
            .rare()
            .shader
            .as_ref()
            .is_some_and(|s| s.layer.is_some())
        {
            flags |= dirty::SHADER;
        }
        if !node.rare().gestures.is_empty() {
            flags |= dirty::PAN;
        }
        // What its classes and styles say of `pointer-events` was worked out
        // before the view was there to hear it.
        if node.props.is_some()
            || node.class_pointer != crate::props::PointerEvents::Auto
            || node.spare
            || node.hidden_in_text
            || node.list.as_ref().is_some_and(|l| l.parent)
            || node.has_overlay_props()
            || node.rare().selection_margins != (Points::ZERO, Points::ZERO)
        {
            flags |= dirty::VIEW_PROPS;
        }
        match kind {
            Kind::Screen => flags |= dirty::SCREEN,
            Kind::Modal => flags |= dirty::MODAL,
            _ => {}
        }
        if node.rare().control.is_some() {
            flags |= dirty::NATIVE;
        }
        if let Some(list) = node.list.as_mut() {
            list.dirty = true;
        }
        if let Some(input) = node.input.as_mut() {
            input.content = None;
            flags |= dirty::INPUT;
            if !input.value.is_empty() {
                flags |= dirty::INPUT_VALUE;
            }
        }
        if let Some(component) = node.rare.as_deref_mut().and_then(|r| r.component.as_mut()) {
            // The new component gets every property, and its slots' names.
            component.changed = component.props.iter().map(|(k, _)| k.clone()).collect();
            component.slots_changed.set(!component.slots.is_empty());
            flags |= dirty::COMPONENT;
        }
        flags
    }

    #[inline]
    /// Sets GPU view `key`'s renderer: sent with its `Create`, or now when
    /// it is made already, with every prop again (a new renderer starts
    /// from none).
    pub(super) fn set_gpu_source(&mut self, key: Key, source: Option<crate::gpu::GpuSource>) {
        let node = &mut self.nodes[key as usize];
        let (id, created) = (node.id, node.created);
        let Some(component) = node.rare.as_deref_mut().and_then(|r| r.component.as_mut()) else {
            return;
        };
        if component.source == source {
            return;
        }
        component.source = source.clone();
        if !created {
            return;
        }
        self.mount.push(MountItem::GpuView { id, source });
        component.changed = component.props.iter().map(|(k, _)| k.clone()).collect();
        let mut flags = dirty::COMPONENT;
        if !component.slots.is_empty() {
            component.slots_changed.set(true);
            flags |= dirty::ANIMATION;
        }
        self.mark(key, flags);
    }

    pub(super) fn mark(&mut self, key: Key, flags: u32) {
        let node = &mut self.nodes[key as usize];
        node.dirty |= flags;
        // A culled view given a transform or an animated value may show
        // away from its frame now, and so may what a view with one holds
        // (`cull.rs`).
        if flags & (dirty::VIEW | dirty::ANIMATION) != 0
            && (node.culled
                || !self.culling.is_empty()
                    && (!node.rare().animated.is_empty()
                        || !node.view_style.transform.ops().is_empty()))
        {
            self.cull_dirty = true;
        }
        if !node.queued {
            node.queued = true;
            self.queue.push(key);
        }
    }

    /// Marks the text block containing `key` (or `key` itself) for rebuild.
    pub(super) fn mark_text_block(&mut self, mut key: Key) {
        loop {
            let node = &self.nodes[key as usize];
            if !node.inline {
                if node.kind == Kind::Text {
                    self.mark(key, dirty::TEXT_BUILD);
                }
                return;
            }
            if node.parent == NO_KEY {
                // A detached span: rebuilt when it is inserted into a block.
                return;
            }
            key = node.parent;
        }
    }

    pub(super) fn flush_dirty(&mut self) {
        loop {
            // The children that moved since, each parent's once.
            self.flush_positions();
            self.flush_dirty_once();
            self.remeasure_changed_texts();
            // Text blocks create the views of new attachments while
            // flushing, which queues them; texts inside attachments built
            // after their block resize them, which builds the block again.
            self.check_attachments();
            if self.queue.is_empty() {
                break;
            }
        }
    }

    pub(super) fn emit_screen_config(&mut self, key: Key) {
        if let Some(config) = self.screen_config(key) {
            self.mount.push(MountItem::ScreenConfig {
                id: self.nodes[key as usize].id,
                config: Box::new(config),
            });
        }
    }

    pub(super) fn flush_dirty_once(&mut self) {
        let mut queue = std::mem::take(&mut self.queue);
        for &key in &queue {
            let Some(node) = self.nodes.get_mut(key as usize) else {
                continue;
            };
            let mut flags = std::mem::take(&mut node.dirty);
            node.queued = false;
            if flags & dirty::TEXT_BUILD != 0 && node.layout.is_some() {
                if self.rebuild_text(key) {
                    flags |= dirty::TEXT_MOUNT;
                }
                // Whether it shows characters (`terminal_layout::Role`).
                self.sync_grid_role(key);
            }
            if flags & dirty::INPUT_MEASURE != 0 {
                self.measure_input_now(key);
            }
            let node = &self.nodes[key as usize];
            if !node.created {
                continue;
            }
            let id = node.id;
            if flags & dirty::VIEW != 0 {
                let style = self.mounted_view_style(key);
                self.mount.push(MountItem::ViewStyle { id, style });
            }
            if flags & dirty::EVENTS != 0 {
                self.mount.push(MountItem::Events {
                    id,
                    events: node.mounted_events(),
                });
            }
            if flags & dirty::IMAGE != 0
                && let Some(image) = &node.rare().image
            {
                // The style's `objectFit`; an image covers its box by
                // default.
                let resize_mode = node.rare().object_fit.unwrap_or_default();
                // Bundled assets with variants: the one for the screen.
                let ratio = self.components.environment.pixel_ratio;
                self.mount.push(MountItem::Image {
                    id,
                    source: image.source.as_ref().map(|s| s.resolved(ratio)),
                    resize_mode,
                    options: crate::mount::ImageOptions {
                        placeholder: image
                            .options
                            .placeholder
                            .as_ref()
                            .map(|s| s.resolved(ratio)),
                        blur_radius: image.options.blur_radius,
                        fade_ms: image.options.fade_ms,
                        position: node.view_style.object_position,
                        rendering: node.view_style.image_rendering,
                        current_color: image.svg_current_color.then(|| self.resolved_paint(key).1),
                    },
                });
            }
            if let Some(scroll) = &node.scroll
                && node.list.as_ref().is_none_or(|l| !l.parent)
            {
                if flags & dirty::SCROLL != 0 {
                    self.mount.push(MountItem::ScrollConfig {
                        id,
                        horizontal: scroll.horizontal,
                        // A built-in bar takes the indicator's place.
                        scrollbar_visible: scroll.scrollbar != crate::ScrollbarSetting::Hidden
                            && scroll.bar.is_none(),
                        replaced: scroll.bar.is_some(),
                        scroll_value: scroll.scroll_value,
                        pull_value: scroll.pull_value,
                        keyboard_dismiss: scroll.keyboard_dismiss,
                        mirrored: node.kind == Kind::List && scroll.horizontal && node.rtl,
                    });
                }
                if flags & dirty::SCROLL_BEHAVIOR != 0 {
                    self.mount.push(MountItem::ScrollBehavior {
                        id,
                        behavior: Box::new(scroll.behavior.clone()),
                    });
                }
                if flags & dirty::REFRESHING != 0 {
                    self.mount.push(MountItem::Refreshing {
                        id,
                        refreshing: scroll.refreshing,
                    });
                }
            }
            if flags & dirty::ANIMATION != 0 {
                let mut bindings = node.rare().animated.clone();
                // A sticky view's animated inset is its scroll view's
                // (`sticky.rs`); other views' insets do not animate.
                if bindings
                    .iter()
                    .any(|(p, _)| matches!(p, AnimationProp::StickyTop | AnimationProp::StickyLeft))
                {
                    if node.rare().sticky.is_none() && !self.inset_warned {
                        self.inset_warned = true;
                        log::warn!(
                            target: "js",
                            "an animated `top` / `left` only moves a `position: sticky` view's sticking point; it is ignored on view {id}"
                        );
                    }
                    bindings.retain(|(p, _)| {
                        !matches!(p, AnimationProp::StickyTop | AnimationProp::StickyLeft)
                    });
                }
                // Its transform's steps come after its parent's perspective.
                let steps = self.perspective_steps(key);
                if steps > 0 {
                    for (prop, _) in &mut bindings {
                        if let AnimationProp::Transform(i) = prop {
                            *i += steps;
                        }
                    }
                }
                if let Some(d) = &node.rare().drawing {
                    bindings.extend(
                        d.slots
                            .iter()
                            .enumerate()
                            .map(|(i, &n)| (AnimationProp::CanvasArg(i as u16), n)),
                    );
                }
                if let Some(layer) = node.rare().shader.as_ref().and_then(|s| s.layer.as_ref()) {
                    bindings.extend(
                        layer
                            .nodes
                            .iter()
                            .enumerate()
                            .map(|(i, &n)| (AnimationProp::CanvasArg(i as u16), n)),
                    );
                }
                if let Some(component) = &node.rare().component {
                    bindings.extend(
                        component
                            .bound
                            .iter()
                            .map(|&(s, n)| (AnimationProp::ComponentSlot(s), n)),
                    );
                }
                if let Some(component) = &node.rare().component
                    && component.slots_changed.replace(false)
                {
                    self.mount.push(MountItem::ComponentPropSlots {
                        id,
                        names: component.slots.clone(),
                    });
                }
                self.mount
                    .push(MountItem::AnimationBindings { id, bindings });
            }
            if flags & dirty::CANVAS != 0
                && let Some(drawing) = &node.rare().drawing
            {
                if drawing.fit().is_some() {
                    // Its size comes with this round's layout.
                    self.fitted_pending.push(key);
                } else {
                    let drawing = self.mounted_drawing(key, drawing);
                    self.mount.push(MountItem::Canvas { id, drawing });
                }
            }
            if flags & dirty::SHADER != 0
                && let Some(shader) = &node.rare().shader
            {
                self.mount.push(MountItem::Shader {
                    id,
                    layer: shader.layer.clone(),
                });
            }
            if flags & dirty::PAN != 0 {
                let mut values = node.rare().gestures;
                if !node.pan_enabled {
                    values.pan_x = None;
                    values.pan_y = None;
                }
                self.mount.push(MountItem::Gestures { id, values });
            }
            if flags & dirty::VIEW_PROPS != 0 {
                self.mount.push(MountItem::ViewProps {
                    id,
                    props: node.mounted_props(),
                });
            } else if flags & dirty::LABEL != 0 {
                let label = node
                    .props
                    .as_ref()
                    .and_then(|p| p.accessibility.label.clone());
                self.mount.push(MountItem::AccessibilityLabel { id, label });
            }
            if flags & dirty::SCREEN != 0 {
                self.emit_screen_config(key);
            }
            if flags & dirty::COMPONENT != 0
                && self.nodes[key as usize].kind == Kind::Native
                && let Some(component) = self.nodes[key as usize].rare().component.as_ref()
                && component.name.is_none()
            {
                log::warn!(target: "js", "a <native> element without `component`");
            }
            if flags & dirty::COMPONENT != 0
                && let Some(component) = self.nodes[key as usize]
                    .rare
                    .as_deref_mut()
                    .and_then(|r| r.component.as_mut())
                && !component.changed.is_empty()
            {
                let changed = std::mem::take(&mut component.changed);
                let props: Vec<_> = changed
                    .into_iter()
                    // A bound prop's value waits until it is unbound.
                    .filter(|name| !component.is_bound(name))
                    .map(|name| {
                        let value = component
                            .props
                            .iter()
                            .find(|(k, _)| *k == name)
                            .map(|(_, v)| v.clone());
                        (name, value)
                    })
                    .collect();
                if !props.is_empty() {
                    self.mount.push(MountItem::ComponentProps { id, props });
                }
            }
            if flags & dirty::NATIVE != 0 && !self.web_unchecked.is_empty() {
                self.settle_web_urls(key);
            }
            let node = &self.nodes[key as usize];
            if flags & dirty::NATIVE != 0
                && let Some(control) = &node.rare().control
            {
                self.mount.push(MountItem::NativeProps {
                    id,
                    props: (**control).clone(),
                });
            }
            if flags & dirty::MODAL != 0
                && let Some(root) = &node.root
            {
                let config = self.modal_config(key, root);
                // A platform presents a dialog when it is inserted, over the
                // window its config names: a dialog inserted in this batch
                // (one that mounts in a window of the app's own already
                // open) gets its config ahead of its insertion.
                let item = MountItem::ModalConfig { id, config };
                match self
                    .mount
                    .iter()
                    .position(|m| matches!(m, MountItem::Insert { child, .. } if *child == id))
                {
                    Some(at) => self.mount.insert(at, item),
                    None => self.mount.push(item),
                }
            }
            if flags & dirty::NAV_SHADER != 0
                && let Some(root) = &node.root
            {
                let shader = root.nav_shader.clone();
                self.mount.push(MountItem::NavShader { id, shader });
            }
            if let Some(input) = &node.input {
                if flags & dirty::INPUT != 0 {
                    let mut config = input.config.clone();
                    // `autoFocus` is the one shot of a field that can take
                    // the keyboard focus as it appears. One disabled or
                    // kept out of that order cannot take it, whether the
                    // focus would be its own or a dialog's first control's.
                    if config.auto_focus
                        && (node.props.as_ref().and_then(|p| p.focusable) == Some(false)
                            || self.disabled_in_tree(key))
                    {
                        config.auto_focus = false;
                    }
                    config.accessory = config
                        .accessory_id
                        .as_deref()
                        .and_then(|name| self.accessories.get(name).copied());
                    // An explicit prop (Rust), then the style key, then
                    // the classes (`placeholder:text-*`, `caret-*`,
                    // `selection:bg-*`).
                    config.placeholder_color = config
                        .placeholder_color
                        .or(node.text_style.placeholder_color);
                    config.selection_color =
                        config.selection_color.or(node.text_style.selection_color);
                    let class = node.class_props.as_deref();
                    if let Some(c) = class {
                        config.placeholder_color = config.placeholder_color.or(c.placeholder_color);
                    }
                    config.selection_color =
                        config.selection_color.or(self.inherited_text_props(key).2);
                    config.caret_color = config
                        .caret_color
                        .or(node.text_style.caret_color)
                        .or(class.and_then(|c| c.caret_color));
                    config.style = scaled(
                        self.inherited_text_style(key).inherit(&node.text_style),
                        node.rare().paragraph.font_multiplier(self.font_scale),
                        self.font_weight_offset,
                    );
                    config.align = directed_align(
                        node.text_style.text_align.unwrap_or_default(),
                        node.rtl && !node.text_style.text_align_physical,
                    );
                    config.rtl = node.text_style.writing_direction.unwrap_or(node.rtl);
                    config.locale = Some(self.components.shaping_locale);
                    // A built-in bar takes the indicator's place.
                    config.scrollbar_visible =
                        input.scrollbar != crate::ScrollbarSetting::Hidden && input.bar.is_none();
                    config.report_scroll = input.bar.is_some() || input.watched;
                    self.mount.push(MountItem::Input {
                        id,
                        config: Box::new(config),
                    });
                }
                if flags & dirty::INPUT_VALUE != 0 {
                    self.mount.push(MountItem::InputValue {
                        id,
                        text: input.value.clone(),
                        count: input.count,
                    });
                }
            }
            if flags & dirty::TEXT_MOUNT != 0 {
                self.queue_text(key);
            }
        }
        queue.clear();
        // Keep the allocation (unless flushing queued more).
        if self.queue.is_empty() {
            self.queue = queue;
        }
    }

    /// Queues input `key` for an `onContentSizeChange` check in this commit
    /// when layout was skipped.
    pub(super) fn queue_input_content_size(&mut self, key: Key) {
        let node = &self.nodes[key as usize];
        if node.events.contains(EventKind::ContentSizeChange) {
            let id = node.id;
            if !self.input_content_changed.contains(&id) {
                self.input_content_changed.push(id);
            }
        }
    }

    /// Reports `onContentSizeChange` for inputs whose text or composition
    /// changed without triggering a relayout.
    pub(super) fn flush_input_content_sizes(&mut self) {
        if self.input_content_changed.is_empty() {
            return;
        }
        let mut pending = std::mem::take(&mut self.input_content_changed);
        for &id in &pending {
            let Ok(key) = self.key(id) else {
                continue;
            };
            let node = &self.nodes[key as usize];
            if !node.created
                || !node.events.contains(EventKind::ContentSizeChange)
                || self.displays_none(key)
            {
                continue;
            }
            let Some(content) = node.input.as_ref().and_then(|i| i.content) else {
                continue;
            };
            self.report_content_size(key, content.size.width.0);
        }
        pending.clear();
        if self.input_content_changed.is_empty() {
            self.input_content_changed = pending;
        }
    }

    /// `onContentSizeChange` of input `key` if the size of its value (at the
    /// content box's width when multiline) changed. An empty input reports
    /// an empty line, as React Native does, though it is measured (sized)
    /// with its placeholder.
    pub(super) fn report_content_size(&mut self, key: Key, width: f32) {
        let node = &self.nodes[key as usize];
        let (Some(input), Some(layout)) = (node.input.as_ref(), node.layout) else {
            return;
        };
        let max = input.config.multiline.then_some(width);
        let (placeholder, empty_line) = (input.placeholder_measured, input.empty_line);
        let Some(LeafContext::Text(cx)) = self.layout.get_node_context_mut(layout) else {
            return;
        };
        let size = if !placeholder {
            let size = measure_text(&self.text_engine, &mut self.measure_cache, cx, max);
            if self.measure_cache.resizing.is_none() {
                cx.prepared = None;
            }
            size
        } else if let Some((hash, size)) = empty_line
            && hash == cx.layout_hash
        {
            size
        } else {
            // Measured once per placeholder and style.
            let hash = cx.layout_hash;
            let mut empty = TextContext::new_for(
                Arc::new(self.input_text(key, "", false)),
                self.merge_paint_spans(),
            );
            let size = measure_text(&self.text_engine, &mut self.measure_cache, &mut empty, max);
            let input = self.nodes[key as usize]
                .input
                .as_mut()
                .expect("input state");
            input.empty_line = Some((hash, size));
            size
        };
        let node = &mut self.nodes[key as usize];
        let input = node.input.as_mut().expect("input state");
        // A size measured with a composition does not stand for the one
        // measured once it ended ([`InputState::composed_size`]); what a
        // commit shows before the composition ends is the value already.
        let composing = input.composing.as_ref().is_some_and(|c| *c != input.value);
        if input.content_size == Some(size) && (composing || !input.composed_size) {
            return;
        }
        input.content_size = Some(size);
        input.composed_size = composing;
        let id = node.id;
        self.events.push(crate::element::JsEvent::Event(
            id,
            EventKind::ContentSizeChange,
            EventPayload::Map(vec![
                ("width", PayloadValue::Number(size.width.0 as f64)),
                ("height", PayloadValue::Number(size.height.0 as f64)),
            ]),
        ));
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

    fn build_scroll_with_header(rows: u32) -> (Core<BenchText>, NodeId, NodeId, NodeId) {
        let mut c = Core::new(BenchText, Size::new(px(400.0), px(800.0)));
        let header_id: NodeId = 2;
        let scroll_id: NodeId = 3;
        let wrapper_id: NodeId = 4;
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
        for op in ops {
            c.apply(op).unwrap();
        }
        let _ = c.commit();
        (c, header_id, scroll_id, wrapper_id)
    }

    fn bench_case(name: &str, iters: u32, mut f: impl FnMut(u32) -> Duration) {
        for i in 0..16 {
            let _ = f(i);
        }
        let mut samples = [Duration::ZERO; 7];
        for sample in &mut samples {
            let mut total = Duration::ZERO;
            for i in 0..iters {
                total += f(i);
            }
            *sample = total / iters;
        }
        samples.sort_unstable();
        eprintln!(
            "{name}: min / median {} / {} ns",
            samples[0].as_nanos(),
            samples[3].as_nanos(),
        );
    }

    /// Verifies that mounting a culled plain row keeps its ancestors' layout
    /// clean (avoiding an O(N) `emit_frames` rescan on the next unrelated
    /// relayout) while still emitting `MountItem::Frame` and preserving
    /// `MountItem::InputContent` for culled `Input` views.
    #[test]
    fn culled_mount_keeps_layout_clean_and_emits_frame_and_input_content() {
        let (mut c, header, scroll, wrapper) = build_scroll_with_header(128);
        let wrapper_key = c.key(wrapper).unwrap();
        let wrapper_layout = c.nodes[wrapper_key as usize].layout.unwrap();
        let scroll_key = c.key(scroll).unwrap();
        let scroll_layout = c.nodes[scroll_key as usize].layout.unwrap();

        // Scroll slightly (small step so row 120 stays culled) to mount fresh
        // culled rows; their frames are emitted directly without marking
        // `wrapper` / `scroll` stale.
        c.set_scroll_offset(scroll, point(Points::ZERO, Points(200.0)), 0);
        let batch = c.commit().unwrap();
        assert!(
            batch
                .items
                .iter()
                .any(|i| matches!(i, MountItem::Frame { .. }))
        );
        assert!(!c.layout.stale(wrapper_layout));
        assert!(!c.layout.stale(scroll_layout));

        // An unrelated header relayout should leave `wrapper` clean without
        // walking its culled children.
        c.apply(style_op(
            header,
            &[
                ("width", StyleValue::Number(360.0)),
                ("height", StyleValue::Number(40.0)),
            ],
        ))
        .unwrap();
        let _ = c.commit();
        assert!(!c.layout.stale(wrapper_layout));
        assert!(!c.layout.stale(scroll_layout));

        // A culled `Input` mounted on scroll must still emit `InputContent`.
        let input_id: NodeId = 500;
        let row_id: NodeId = 10 + 120;
        c.apply(Op::Create {
            id: input_id,
            tag: Tag::Input,
        })
        .unwrap();
        c.apply(style_op(
            input_id,
            &[
                ("width", StyleValue::Number(200.0)),
                ("height", StyleValue::Number(32.0)),
            ],
        ))
        .unwrap();
        c.apply(Op::Insert {
            parent: row_id,
            child: input_id,
            before: None,
        })
        .unwrap();
        let _ = c.commit();
        let input_k = c.key(input_id).unwrap() as usize;
        assert!(!c.nodes[input_k].created, "Input should start culled");
        c.set_scroll_offset(scroll, point(Points::ZERO, Points(120.0 * 40.0)), 0);
        let batch = c.commit().unwrap();
        assert!(
            batch
                .items
                .iter()
                .any(|i| matches!(i, MountItem::InputContent { id, .. } if *id == input_id)),
            "culled Input must emit InputContent when mounted"
        );
    }

    /// `cargo test --release -p nsh-core --lib bench_culled_mount_relayout -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_culled_mount_relayout() {
        let rows = 20_000u32;

        // 1. Scroll +40px (mounts a fresh culled row), then time an unrelated header relayout.
        {
            let (mut c, header, scroll, _wrapper) = build_scroll_with_header(rows);
            let mut y = 4000.0f32;
            c.set_scroll_offset(scroll, point(Points::ZERO, Points(y)), 0);
            let _ = c.commit();
            bench_case("unrelated_relayout_after_culled_mount_20k", 100, |i| {
                y = if y > 600_000.0 { 4000.0 } else { y + 40.0 };
                c.set_scroll_offset(scroll, point(Points::ZERO, Points(y)), 0);
                let _ = c.commit();
                let w = if i % 2 == 0 { 380.0 } else { 400.0 };
                let start = Instant::now();
                c.apply(style_op(
                    header,
                    &[
                        ("width", StyleValue::Number(w)),
                        ("height", StyleValue::Number(40.0)),
                    ],
                ))
                .unwrap();
                black_box(c.commit());
                start.elapsed()
            });
        }

        // 2. Combined frame: scroll +40px + unrelated header width toggle in one commit.
        {
            let (mut c, header, scroll, _wrapper) = build_scroll_with_header(rows);
            let mut y = 4000.0f32;
            c.set_scroll_offset(scroll, point(Points::ZERO, Points(y)), 0);
            let _ = c.commit();
            bench_case("scroll_mount_and_unrelated_relayout_20k", 100, |i| {
                y = if y > 600_000.0 { 4000.0 } else { y + 40.0 };
                let w = if i % 2 == 0 { 380.0 } else { 400.0 };
                let start = Instant::now();
                c.set_scroll_offset(scroll, point(Points::ZERO, Points(y)), 0);
                c.apply(style_op(
                    header,
                    &[
                        ("width", StyleValue::Number(w)),
                        ("height", StyleValue::Number(40.0)),
                    ],
                ))
                .unwrap();
                black_box(c.commit());
                start.elapsed()
            });
        }

        // 3. Control: unrelated header relayout without mounting new culled rows.
        {
            let (mut c, header, scroll, _wrapper) = build_scroll_with_header(rows);
            c.set_scroll_offset(scroll, point(Points::ZERO, Points(4000.0)), 0);
            let _ = c.commit();
            bench_case("unrelated_relayout_control_20k", 100, |i| {
                let w = if i % 2 == 0 { 380.0 } else { 400.0 };
                let start = Instant::now();
                c.apply(style_op(
                    header,
                    &[
                        ("width", StyleValue::Number(w)),
                        ("height", StyleValue::Number(40.0)),
                    ],
                ))
                .unwrap();
                black_box(c.commit());
                start.elapsed()
            });
        }
    }
}
