//! Styles, painting, direction and drawing.

use super::*;

impl<M: TextEngine> Core<M> {
    /// Pushes the effective taffy style of `key`: the JS style, adjusted
    /// for scroll containers and list cells.
    pub(super) fn sync_layout_style(&mut self, key: Key) {
        let node = &self.nodes[key as usize];
        let (Some(layout), Some(base)) = (node.layout, node.rare().base_layout.as_deref()) else {
            return;
        };
        let mut style = base.clone();
        let kind = node.kind;
        if let Some(root) = self.nodes[key as usize].root.as_mut() {
            // Laid out again with its size by `layout_roots`.
            root.laid_out = None;
        }
        let node = &self.nodes[key as usize];
        match kind {
            Kind::Scroll => {
                // Children may overflow along the scroll axis; a horizontal
                // scroll lays its content out in a row.
                let horizontal = node.scroll.as_ref().is_some_and(|s| s.horizontal);
                if horizontal {
                    style.flex_direction = taffy::FlexDirection::Row;
                    style.overflow.x = Overflow::Scroll;
                    if node.rtl {
                        // Laid out left to right (with the authored sides)
                        // and mirrored by `emit_frames`: right to left, a
                        // row would overflow to negative offsets.
                        std::mem::swap(&mut style.padding.left, &mut style.padding.right);
                        std::mem::swap(&mut style.border.left, &mut style.border.right);
                        style.direction = taffy::Direction::Ltr;
                    }
                } else {
                    style.overflow.y = Overflow::Scroll;
                }
            }
            Kind::List => {
                style.overflow = taffy::Point {
                    x: Overflow::Hidden,
                    y: Overflow::Hidden,
                }
            }
            Kind::Cell => {
                // Cells are their own layout roots (the list gives them a
                // definite cross size to stretch, or max-content to align,
                // and positions them): a change in one row never relayouts
                // the rest of the tree.
                let horizontal = self
                    .nodes
                    .get(node.parent as usize)
                    .and_then(|p| p.scroll.as_ref())
                    .is_some_and(|s| s.horizontal);
                style.position = Position::Relative;
                if horizontal {
                    style.size.height = taffy::Dimension::percent(1.0);
                } else {
                    style.size.width = taffy::Dimension::percent(1.0);
                }
            }
            // `position: fixed` in its root view's box.
            Kind::Overlay => style.position = Position::Absolute,
            _ => {}
        }
        if node.fixed_view {
            style.position = Position::Fixed;
        }
        let was_hidden = self.layout.displays_none(layout);
        if self.layout.set_style(layout, style) {
            self.needs_layout = true;
            self.sync_layout_hidden(key, was_hidden);
        }
    }

    pub(super) fn set_inline_style(
        &mut self,
        id: NodeId,
        style: Box<Style>,
        patch: StylePatch,
    ) -> Result<(), ApplyError> {
        let key = self.key(id)?;
        let node = &mut self.nodes[key as usize];
        node.set_rare(patch, |r| &mut r.inline_style);
        if node.classes.is_some() || node.spaced() || node.rare().inline_style.reads_current_color()
        {
            self.restyle(key);
            return Ok(());
        }
        let mut props = node.class_props.as_deref().cloned().unwrap_or_default();
        style.node_props(&mut props);
        self.set_class_props(key, props);
        self.set_style(id, *style)
    }

    /// Marks `key`'s children whose corners follow it
    /// ([`Prop::ParentCorners`]), and theirs, for their styles again.
    pub(super) fn mark_parent_corners(&mut self, key: Key) {
        if self.parent_cornered.is_empty() {
            return;
        }
        let children: Vec<Key> = self
            .parent_cornered
            .iter()
            .filter_map(|&id| self.slots.get(id as usize).copied())
            .filter(|&c| {
                let n = &self.nodes[c as usize];
                n.rare().parent_corners && n.parent == key
            })
            .collect();
        for c in children {
            self.mark(c, dirty::VIEW);
            self.mark_parent_corners(c);
        }
    }

    pub(super) fn set_style(&mut self, id: NodeId, style: Style) -> Result<(), ApplyError> {
        let key = self.key(id)?;
        let Style {
            mut layout,
            mut view,
            text,
            paint,
            animated,
            z_index,
            vertical_align,
            direction,
            logical,
            pending,
            perspective,
        } = style;
        if animated
            .iter()
            .any(|(p, _)| matches!(p, AnimationProp::BackgroundColor))
        {
            // The animated color must show: a gradient drawn over it would
            // hide it.
            view.clear_background_images();
        }
        if key != self.root {
            self.nodes[key as usize].direction = direction;
        }
        let rtl = self.resolved_rtl(key);
        let mut pending = pending;
        let sticky = prepare_layout(&mut layout, &mut view, &logical, &mut pending, rtl);
        self.prepare_borders(&mut layout, &view);
        // An input always clips: it scrolls its own text, so text taller than
        // its box (a fixed height, a `maxHeight`) stays in it and must not
        // grow the content size of a scroll view around it.
        let input = self.nodes[key as usize].kind == Kind::Input;
        clip_overflow(&mut layout, view.overflow_hidden || input);
        self.install_style(
            key,
            StyleRecord {
                layout,
                view,
                text,
                paint: (paint != PaintStyle::default()).then(|| Rc::new(paint)),
                animated,
                sticky,
                perspective,
                object_fit: pending.object_fit,
                wants_fixed: pending.fixed_position,
                env: pending.env,
                z_index,
                vertical_align,
                has_logical: !logical.is_empty(),
                rtl,
            },
        );
        Ok(())
    }

    /// Installs a cached [`classes::ResolvedClassStyle`] on `key`, sharing
    /// its records with the other nodes styled alike.
    pub(super) fn apply_resolved_style(
        &mut self,
        key: Key,
        resolved: &classes::ResolvedClassStyle,
    ) {
        self.set_class_props_shared(key, resolved.props.as_ref());
        self.install_style(
            key,
            StyleRecord {
                layout: resolved.layout.clone(),
                view: resolved.view.clone(),
                text: resolved.text.clone(),
                paint: resolved.paint.clone(),
                animated: Vec::new(),
                sticky: resolved.sticky,
                perspective: resolved.perspective,
                object_fit: resolved.object_fit,
                wants_fixed: resolved.wants_fixed,
                env: crate::style::EnvEdges::default(),
                z_index: resolved.z_index,
                vertical_align: resolved.vertical_align,
                has_logical: resolved.has_logical,
                rtl: resolved.rtl,
            },
        );
    }

    /// Makes `record` `key`'s style and marks what changed: the one path of
    /// a node resolved alone ([`Self::set_style`]) and of a cached class
    /// style ([`Self::apply_resolved_style`]).
    pub(super) fn install_style(
        &mut self,
        key: Key,
        record: StyleRecord<impl LayoutSlot, impl StyleSlot<ViewStyle>, impl StyleSlot<TextStyle>>,
    ) {
        let StyleRecord {
            mut layout,
            view,
            text,
            paint,
            animated,
            sticky,
            perspective,
            object_fit,
            wants_fixed,
            env,
            z_index,
            vertical_align,
            has_logical,
            rtl,
        } = record;
        let hid_before = self.nodes[key as usize]
            .layout
            .is_some_and(|l| self.layout.displays_none(l));
        let node = &mut self.nodes[key as usize];
        node.has_logical = has_logical;
        if node.rare().sticky.as_deref() != sticky.as_ref() {
            self.set_sticky(key, sticky.map(Box::new));
        }
        let node = &mut self.nodes[key as usize];
        if node.rare().child_perspective != perspective {
            node.set_rare(perspective, |r| &mut r.child_perspective);
            // Its children's transforms compose it (their animated steps
            // move by its steps).
            let children = node.children.clone();
            for c in children {
                // Not one released, still listed after a deferred detach.
                if self.nodes.contains(c as usize) {
                    self.mark(c, dirty::VIEW | dirty::ANIMATION);
                }
            }
        }
        let node = &mut self.nodes[key as usize];
        if node.rare().object_fit != object_fit {
            node.set_rare(object_fit, |r| &mut r.object_fit);
            if node.rare().image.is_some() {
                self.mark(key, dirty::IMAGE);
            } else if let Some(control) = node.rare.as_deref_mut().and_then(|r| r.control.as_mut())
            {
                // A video is contained by default.
                let fit = object_fit.unwrap_or(ResizeMode::Contain);
                apply_native(control, NativeProp::VideoResizeMode(fit));
                self.mark(key, dirty::NATIVE);
            }
        }
        let node = &mut self.nodes[key as usize];
        if node.wants_fixed != wants_fixed {
            // Made an overlay, or a view again: at once while it is in no
            // parent (classes are set before the node is inserted), else as
            // the commit starts.
            node.wants_fixed = wants_fixed;
            let id = node.id;
            if node.parent == NO_KEY {
                self.fix_or_unfix(key);
            } else {
                self.fixed_changed.push((key, id));
            }
        }
        // `env()`'s terms, on the edges their declarations name (left and
        // right are physical, right to left too).
        let env = (!env.is_empty()).then(|| (env, self.env_insets(key, &env)));
        let node = &mut self.nodes[key as usize];
        let id = node.id;
        match env {
            Some(env) => {
                node.set_rare(Some(Box::new(env)), |r| &mut r.env);
                self.env_styled.insert(id);
            }
            None => {
                if node
                    .rare
                    .as_deref_mut()
                    .and_then(|r| r.env.take())
                    .is_some()
                {
                    self.env_styled.remove(&id);
                }
            }
        }
        let node = &mut self.nodes[key as usize];
        let mut extra = node.rare().insets.as_deref().copied();
        if let Some((_, applied)) = node.rare().env.as_deref() {
            let sum = |a: EdgeInsets, b: EdgeInsets| EdgeInsets {
                top: a.top + b.top,
                right: a.right + b.right,
                bottom: a.bottom + b.bottom,
                left: a.left + b.left,
            };
            let [p, m] = extra.unwrap_or_default();
            extra = Some([sum(p, applied[0]), sum(m, applied[1])]);
        }
        if let Some([padding, margin]) = extra.as_ref() {
            let layout = layout.to_mut();
            // On top of points; percentages cannot take an addition.
            let add = |p: &mut taffy::LengthPercentage, d: f32| {
                if let taffy::style::ExpandedLengthPercentage::Length(v) = p.expand() {
                    *p = taffy::LengthPercentage::length(v + d);
                }
            };
            add(&mut layout.padding.top, padding.top.0);
            add(&mut layout.padding.right, padding.right.0);
            add(&mut layout.padding.bottom, padding.bottom.0);
            add(&mut layout.padding.left, padding.left.0);
            // `auto` margins stay automatic.
            let add = |m: &mut taffy::LengthPercentageAuto, d: f32| {
                if let taffy::style::ExpandedLengthPercentageAuto::Length(v) = m.expand() {
                    *m = taffy::LengthPercentageAuto::length(v + d);
                }
            };
            add(&mut layout.margin.top, margin.top.0);
            add(&mut layout.margin.right, margin.right.0);
            add(&mut layout.margin.bottom, margin.bottom.0);
            add(&mut layout.margin.left, margin.left.0);
        }
        let node = &mut self.nodes[key as usize];
        let flipped = node.rtl != rtl;
        node.rtl = rtl;
        // A shared record installed already (or an equal one) changes
        // nothing visual: the comparisons below are skipped.
        let view_same = view.same(&node.view_style);
        let new_view = view.get();
        // `objectPosition` and `imageRendering` are the image's
        // (`MountItem::Image`), not the view's.
        let position_changed = !view_same
            && (node.view_style.object_position != new_view.object_position
                || node.view_style.image_rendering != new_view.image_rendering);
        let view_changed = !view_same
            && (!position_changed
                || node.view_style
                    != ViewStyle {
                        object_position: node.view_style.object_position,
                        image_rendering: node.view_style.image_rendering,
                        ..new_view.clone()
                    });
        // A span's background and visibility are part of its block's text.
        let span_drawing_changed = !view_same
            && node.inline
            && node.kind == Kind::Text
            && (span_background(&node.view_style, node.id) != span_background(new_view, node.id)
                || node.view_style.hidden != new_view.hidden);
        let overflow_clip_changed =
            !view_same && node.view_style.overflow_hidden != new_view.overflow_hidden;
        // Clipping decides whether a nowrap line takes its ellipsis.
        let clip_changed = overflow_clip_changed && !node.inline && node.kind == Kind::Text;
        let text_same = text.same(&node.text_style);
        let font_size_changed = !text_same
            && (node.text_style.font_size != text.get().font_size
                || node.text_style.font_size_em != text.get().font_size_em);
        let text_changed = !text_same || span_drawing_changed;
        // What its children inherit as `currentColor`.
        let passed_color = |node: &Node, text: &TextStyle| text.color.or(node.inherits.color);
        let color_passed =
            !text_same && passed_color(node, &node.text_style) != passed_color(node, text.get());
        let animation_changed = node.rare().animated != animated;
        let paint_changed = !opt_rc_eq(node.rare().paint.as_ref(), paint.as_ref());
        let z_changed = node.z_index != z_index;
        // An attachment's place in its line is part of its block's text,
        // and so is a span's baseline shift.
        let align_changed = node.rare().vertical_align != vertical_align && node.inline;
        // ... and so is the content's of a render placed there.
        let content_align_changed = node.rare().vertical_align != vertical_align && !node.inline;
        let accent_changed = !view_same && node.view_style.accent_color != new_view.accent_color;
        // The color transition the texts inside ease their inherited color
        // with ([`Inherited::color_transition`]).
        let color_transition_changed = !view_same
            && text.get().color.is_some()
            && color_transition(&node.view_style) != color_transition(new_view);
        let transform_plain_changed = !view_same
            && node.view_style.transform.ops().is_empty() != new_view.transform.ops().is_empty();
        view.install(&mut node.view_style);
        text.install(&mut node.text_style);
        if paint_changed {
            node.set_rare(paint, |r| &mut r.paint);
        }
        node.set_rare(animated, |r| &mut r.animated);
        node.z_index = z_index;
        node.set_rare(vertical_align, |r| &mut r.vertical_align);
        if transform_plain_changed {
            self.invalidate_parent_column(key);
        }
        if !view_same || animation_changed {
            self.sync_reclaim_self(key);
        }
        // Its fill, border and corners (`terminal_layout::Role`).
        self.sync_grid_role(key);
        if overflow_clip_changed {
            self.hit_epoch += 1;
        }
        if clip_changed {
            self.mark(key, dirty::TEXT_BUILD);
        }
        if align_changed {
            self.mark_text_block(key);
        } else if content_align_changed && let Some(place) = self.placed_in_text(key) {
            self.mark_text_block(place);
        }
        if z_changed {
            self.restack(key);
        }
        let node = &mut self.nodes[key as usize];
        fn keep_base(slot: &mut Option<Box<taffy::Style>>, layout: impl LayoutSlot) {
            match slot {
                Some(base) => **base = layout.into_owned(),
                None => *slot = Some(Box::new(layout.into_owned())),
            }
        }
        if node.kind.derives_layout() || node.fixed_view {
            keep_base(&mut node.rare_mut().base_layout, layout);
            self.sync_layout_style(key);
        } else if let Some(l) = node.layout {
            // A style that only changed what is painted lays nothing out.
            if layout.set_on(&mut self.layout, l) {
                self.needs_layout = true;
            }
        } else if node.kind == Kind::Text {
            // A span: kept for when it is a block again. Its padding is
            // part of its block's text (horizontal: room in the line;
            // vertical: its background's).
            let padding = |l: &taffy::Style| l.padding;
            let padded =
                node.rare().base_layout.as_deref().map(padding) != Some(padding(layout.get()));
            keep_base(&mut node.rare_mut().base_layout, layout);
            if padded && node.inline {
                self.mark_text_block(key);
            }
        }
        let hid_after = self.nodes[key as usize]
            .layout
            .is_some_and(|l| self.layout.displays_none(l));
        if hid_before != hid_after {
            if self.nodes[key as usize].subtree_overlays > 0 {
                self.queue_overlays_in(key, true);
            }
            if self.modal_count > 0 {
                self.modals_dirty = true;
                self.dirty_overlay_watch();
            }
        }
        // Children taking its corners (inside its borders and padding)
        // take the new ones.
        self.mark_parent_corners(key);
        let mut flags = 0;
        if view_changed || (!self.nodes[key as usize].is_overlay() && hid_before != hid_after) {
            flags |= dirty::VIEW;
            // A drawing filling with the view's background paints the new
            // one.
            if self.nodes[key as usize]
                .rare()
                .drawing
                .as_ref()
                .is_some_and(|d| d.paints_background())
            {
                flags |= dirty::CANVAS;
            }
        }
        if position_changed && self.nodes[key as usize].rare().image.is_some() {
            flags |= dirty::IMAGE;
        }
        if accent_changed {
            self.sync_accent(key);
        }
        // A sticky view's animated inset is part of its range.
        self.sticky_changed |=
            animation_changed && self.nodes[key as usize].rare().sticky.is_some();
        let parent = self.nodes[key as usize].parent;
        let in_perspective = parent != NO_KEY
            && self.nodes[parent as usize]
                .rare()
                .child_perspective
                .is_some();
        if animation_changed
            || view_changed
                && in_perspective
                && !self.nodes[key as usize].rare().animated.is_empty()
        {
            // Its animated steps move with its parent's perspective.
            flags |= dirty::ANIMATION;
        }
        if flags != 0 {
            self.mark(key, flags);
        }
        if text_changed || flipped {
            match self.nodes[key as usize].kind {
                Kind::Text => {
                    self.mark_text_block(key);
                    // Texts inside its attachments take its color.
                    if color_passed {
                        self.mark_inheriting_text(key);
                    }
                }
                Kind::Input => {
                    self.measure_input(key);
                    self.mark(key, dirty::INPUT);
                }
                // Text inside inherits it (CSS).
                _ if text_changed => self.mark_inheriting_text(key),
                _ => {}
            }
        }
        if font_size_changed {
            self.font_sized_changed(key);
        }
        // A canvas painting with its view's style (`currentColor` too) sees
        // the change, and the nodes inside take what it passes on now.
        if paint_changed || text_changed {
            self.mark_painted(key);
            self.repass(key);
        } else if color_transition_changed {
            self.repass(key);
        }
        if flipped {
            self.direction_changed(key);
            // Its own `direction` turned it: classes resolved for the other
            // direction (`pl-*`, `rtl:`) resolve again.
            if self.reads_direction(key) {
                self.restyle(key);
            }
            self.parts_direction_changed(key);
            self.scroll_direction_changed(key);
        }
    }

    /// Marks `key` to be drawn again if it paints with its view's style:
    /// a canvas whose drawing does ([`crate::canvas::Drawing::view_paints`]),
    /// or an `svg()` drawn as an image, which paints `currentColor`.
    pub(super) fn mark_painted(&mut self, key: Key) {
        let node = &self.nodes[key as usize];
        if node.kind == Kind::Canvas {
            if node
                .rare()
                .drawing
                .as_ref()
                .is_some_and(|d| !d.view_paints.is_empty())
            {
                self.mark(key, dirty::CANVAS);
            }
        } else if node
            .rare()
            .image
            .as_ref()
            .is_some_and(|i| i.svg_current_color)
        {
            self.mark(key, dirty::IMAGE);
        }
    }

    /// Canvas `key`'s `drawing` as its platform gets it: its
    /// [`crate::canvas::Drawing::view_paints`] resolved with its style and
    /// its box.
    pub(super) fn mounted_drawing(
        &self,
        key: Key,
        drawing: &Arc<crate::canvas::Drawing>,
    ) -> Arc<crate::canvas::Drawing> {
        if drawing.view_paints.is_empty() {
            return drawing.clone();
        }
        let node = &self.nodes[key as usize];
        let (paint, current) = self.resolved_paint(key);
        let style = &node.view_style;
        let images = style
            .effects
            .as_deref()
            .map_or(&[][..], |e| &e.background_images[..]);
        let size = if node.frame == Bounds::UNSET {
            Size::default()
        } else {
            node.frame.size
        };
        Arc::new(drawing.painted(&paint, current, style.background_color, images, size))
    }

    /// Sends the canvases fitting a view box that changed or were given
    /// another size this round, with the size the layout gave them.
    pub(super) fn send_fitted(&mut self) {
        let mut pending = std::mem::take(&mut self.fitted_pending);
        pending.sort_unstable();
        pending.dedup();
        for &key in &pending {
            let Some(node) = self.nodes.get(key as usize) else {
                continue;
            };
            if !node.created {
                continue;
            }
            let Some(drawing) = &node.rare().drawing else {
                continue;
            };
            let (id, drawing) = (node.id, self.mounted_drawing(key, drawing));
            self.mount.push(MountItem::Canvas { id, drawing });
        }
        pending.clear();
        self.fitted_pending = pending;
    }

    fn enclosing_text_font_multiplier(&self, key: Key) -> f32 {
        let mut k = self.nodes[key as usize].parent;
        while k != NO_KEY {
            let node = &self.nodes[k as usize];
            if node.kind == Kind::Text && !node.inline {
                return node.rare().paragraph.font_multiplier(self.font_scale);
            }
            k = node.parent;
        }
        self.font_scale
    }

    fn canvas_natural_size(
        &self,
        key: Key,
        drawing: &crate::canvas::Drawing,
    ) -> Option<Size<Points>> {
        let fit = drawing.fit()?;
        let Some(base) = self.nodes[key as usize].rare().canvas_font_size else {
            return Some(fit.size);
        };
        let multiplier = self.enclosing_text_font_multiplier(key);
        let raw = self.font_size_at(key) * multiplier / base.0;
        let scale = if raw.is_finite() { raw.max(0.0) } else { 0.0 };
        Some(Size::new(
            Points(fit.size.width.0 * scale),
            Points(fit.size.height.0 * scale),
        ))
    }

    pub(super) fn sync_canvas_natural_size(
        &mut self,
        key: Key,
        drawing: &crate::canvas::Drawing,
    ) -> bool {
        let natural = self.canvas_natural_size(key, drawing);
        let target = natural.map(|n| LeafContext::Image(Some(n)));
        let Some(layout) = self.nodes[key as usize].layout else {
            return false;
        };
        let changed = match (self.layout.get_node_context(layout), &target) {
            (Some(LeafContext::Image(cur)), Some(LeafContext::Image(next))) => cur != next,
            (None, None) => false,
            _ => true,
        };
        if changed {
            self.layout.set_node_context(layout, target);
            self.layout.mark_dirty(layout);
            self.needs_layout = true;
            return true;
        }
        false
    }

    /// A moved subtree, a changed font size or a changed text font scale
    /// can resize every font-sized canvas inside `key`.
    pub(super) fn font_sized_changed(&mut self, key: Key) {
        if self.font_sized_readers == 0 || !self.nodes.contains(key as usize) {
            return;
        }
        let mut stack = vec![key];
        while let Some(k) = stack.pop() {
            let node = &self.nodes[k as usize];
            if node.rare().canvas_font_size.is_some() {
                self.font_sized_pending.push(k);
            }
            // Not one released, still listed after a deferred detach.
            stack.extend(
                node.children
                    .iter()
                    .filter(|&&c| self.nodes.contains(c as usize)),
            );
        }
    }

    pub(super) fn sync_font_sized_canvases(&mut self) {
        let mut pending = std::mem::take(&mut self.font_sized_pending);
        pending.sort_unstable();
        pending.dedup();
        for &key in &pending {
            let Some(drawing) = self.nodes.get(key as usize).and_then(|n| {
                n.rare().canvas_font_size?;
                n.rare().drawing.clone()
            }) else {
                continue;
            };
            if self.sync_canvas_natural_size(key, &drawing) {
                self.mark(key, dirty::CANVAS);
            }
        }
        pending.clear();
        self.font_sized_pending = pending;
    }

    /// The paint properties canvas `key` paints with (its own over those
    /// of the views around it, as CSS inherits them) and its text color,
    /// for `currentColor`.
    pub(super) fn resolved_paint(&self, key: Key) -> (PaintStyle, crate::style::Color) {
        let node = &self.nodes[key as usize];
        let inherited = &node.inherits;
        let paint = match node.rare().paint.as_deref() {
            Some(own) => own.inherit(&inherited.paint),
            None => inherited.paint.clone(),
        };
        let color = node.text_style.color.unwrap_or(inherited.style.color);
        (paint, color)
    }

    /// The direction `key` lays out in: its own, else its parent's (the
    /// root's while detached).
    pub(super) fn resolved_rtl(&self, key: Key) -> bool {
        let node = &self.nodes[key as usize];
        if let Some(rtl) = node.direction {
            return rtl;
        }
        match node.parent {
            NO_KEY => key != self.root && self.nodes[self.root as usize].rtl,
            parent => self.nodes[parent as usize].rtl,
        }
    }

    /// Re-resolves the direction of `key` (moved, or its parent's changed)
    /// and of the nodes inheriting it.
    pub(super) fn update_direction(&mut self, key: Key) {
        let rtl = self.resolved_rtl(key);
        if self.nodes[key as usize].rtl == rtl {
            return;
        }
        self.flip_direction(key, rtl);
        self.direction_changed(key);
    }

    pub(super) fn direction_changed(&mut self, key: Key) {
        self.components
            .executor
            .watches
            .borrow_mut()
            .directions_dirty = true;
        let children = self.nodes[key as usize].children.clone();
        for child in children {
            // Not one released, still listed after a deferred detach.
            if self.nodes.contains(child as usize) {
                self.update_direction(child);
            }
        }
    }

    /// Lays `key` out in the other direction. Its left and right properties
    /// keep their sides, as in CSS; its start / end ones move with the
    /// direction, so it is styled again when it has some.
    pub(super) fn flip_direction(&mut self, key: Key, rtl: bool) {
        let direction = if rtl {
            taffy::Direction::Rtl
        } else {
            taffy::Direction::Ltr
        };
        let node = &mut self.nodes[key as usize];
        node.rtl = rtl;
        // A spaced child's margin is on its end side.
        let logical = node.has_logical || node.spaced();
        let kind = node.kind;
        if let Some(base) = node
            .rare
            .as_deref_mut()
            .and_then(|r| r.base_layout.as_deref_mut())
        {
            base.direction = direction;
            self.sync_layout_style(key);
        } else if let Some(l) = node.layout {
            let mut layout = self.layout.style(l).clone();
            layout.direction = direction;
            self.layout.set_style(l, layout);
            self.needs_layout = true;
        }
        self.mark(key, dirty::VIEW);
        if logical || self.reads_direction(key) {
            self.restyle(key);
        }
        self.parts_direction_changed(key);
        self.scroll_direction_changed(key);
        match kind {
            Kind::Text => self.mark_text_block(key),
            Kind::Input => {
                self.measure_input(key);
                self.mark(key, dirty::INPUT);
            }
            _ => {}
        }
    }

    /// Updates a horizontal scroll view or list after its resolved direction
    /// flipped: keeps a list's mirrored flag in step, re-emits its
    /// `ScrollConfig`, resets a scroll view to its new start edge, and forces
    /// frame re-emission when a horizontal scroll view's children mirror in
    /// `emit_frames_in` despite its Taffy layout staying `Ltr`.
    pub(super) fn scroll_direction_changed(&mut self, key: Key) {
        let node = &mut self.nodes[key as usize];
        let rtl = node.rtl;
        if let Some(list) = node.list.as_mut() {
            list.set_mirrored(rtl && list.horizontal);
        }
        let (id, kind, layout, created) = (node.id, node.kind, node.layout, node.created);
        if let Some(scroll) = node.scroll.as_mut()
            && scroll.horizontal
            && node.list.as_ref().is_none_or(|l| !l.parent)
        {
            // Back to the start side: the right end right to left (once the
            // content is known again).
            scroll.content = None;
            if !rtl && created {
                self.commands.push((
                    id,
                    Command::ScrollTo {
                        x: Points::ZERO,
                        y: Points::ZERO,
                        animated: false,
                    },
                ));
            }
            if kind == Kind::Scroll {
                let children = node.children.clone();
                for child in children {
                    if self.nodes.contains(child as usize) {
                        self.nodes[child as usize].emitted = None;
                    }
                }
                if let Some(layout) = layout {
                    self.layout.mark_dirty(layout);
                }
                self.needs_layout = true;
            }
            self.mark(key, dirty::SCROLL);
        }
    }
}
