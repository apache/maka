//! Frame geometry and emitting frames.

use super::*;

impl<M: TextEngine> Core<M> {
    /// The frame geometry of laid-out `key` (`unrounded`, the view around
    /// it at `origin`), as [`Core::emit_frames_in`] gives made views
    /// theirs and [`Core::cull_frames_in`] culled ones. With `mirror_rtl`,
    /// a child of a right-to-left horizontal scroll view is mirrored in its
    /// content, or in its viewport when the content is shorter and the view
    /// cannot zoom: that starts at the right too.
    #[inline]
    pub(super) fn frame_geometry(
        &self,
        key: Key,
        layout: LayoutId,
        unrounded: &taffy::Layout,
        origin: Origin,
        ratio: taffy::Size<f32>,
        mirror_rtl: bool,
    ) -> FrameGeometry {
        // An absolute view in a positioned parent (React Native's default
        // `relative`) is placed in that parent, whose origin is `origin`,
        // summed in the same order as `layout_origin` sums it: only one
        // placed further up walks there (every cell of a table would walk to
        // the root, each frame the tree is laid out).
        let position = self.layout.style(layout).position;
        let escaping = position == Position::Fixed
            || (position == Position::Absolute
                && !self
                    .layout
                    .parent(layout)
                    .is_some_and(|p| self.layout.style(p).position.is_positioned()));
        let containing = if escaping {
            self.containing_origin(layout)
        } else {
            origin
        };
        let l = rounded(unrounded, containing, ratio);
        let offset = origin.to(containing, ratio);
        let mut frame = rect(
            l.location.x + offset.x,
            l.location.y + offset.y,
            l.size.width,
            l.size.height,
        );
        let mut mirrored = false;
        if mirror_rtl
            && let Some(parent) = self.nodes.get(self.nodes[key as usize].parent as usize)
            && parent.rtl
            && let Some(ScrollState {
                horizontal: true,
                content: Some(content),
                behavior,
                ..
            }) = parent.scroll.as_deref()
            && parent.kind == Kind::Scroll
        {
            // Zoom scales the room beside short content too, which would push
            // the content out of the view, and `centerContent` adds its own.
            let width = if behavior.zooms() {
                content.width
            } else {
                content.width.max(parent.frame.size.width)
            };
            frame.origin.x = width - frame.origin.x - frame.size.width;
            mirrored = true;
        }
        let selection_margins = if self.nodes[key as usize].kind == Kind::Text {
            let style_margin = self.layout.style(layout).margin;
            let left = if style_margin.left.is_auto() {
                Points(round(unrounded.margin.left, ratio.width).max(0.0))
            } else {
                Points::ZERO
            };
            let right = if style_margin.right.is_auto() {
                Points(round(unrounded.margin.right, ratio.width).max(0.0))
            } else {
                Points::ZERO
            };
            if mirrored {
                (right, left)
            } else {
                (left, right)
            }
        } else {
            (Points::ZERO, Points::ZERO)
        };
        FrameGeometry {
            escaping,
            containing,
            rounded: l,
            frame,
            selection_margins,
        }
    }

    /// Emits the frame of `key` and its subtree (if changed).
    pub(super) fn emit_frames(&mut self, key: Key) {
        let parent = self.nodes[key as usize].parent;
        let hidden = parent != NO_KEY && self.displays_none(parent);
        let origin = self.nodes[key as usize]
            .layout
            .and_then(|l| self.layout.parent(l))
            .map_or(Origin::default(), |parent| self.box_origin(parent));
        self.emit_frames_in(key, hidden, origin);
    }

    /// [`Core::emit_frames`] of `key`, `hidden` when a view around it is
    /// `display: none`. A view in such a subtree has no frame whatever
    /// Taffy keeps for it: Taffy can leave a node moved into a hidden
    /// subtree with its former layout (its dirty marking stops at the
    /// first node whose cache is empty, which hidden nodes' always are),
    /// and never rounds the absolutely positioned ones there (they are
    /// rounded through their containing block, which hidden layout does
    /// not record), so their native views would keep showing at their
    /// former size in a parent of no size.
    ///
    /// `origin` is where the layout of the view around it is in its layout
    /// root ([`Origin`]), carried down the walk.
    pub(super) fn emit_frames_in(&mut self, key: Key, hidden: bool, origin: Origin) {
        let node = &self.nodes[key as usize];
        let Some(layout) = node.layout else { return };
        if !node.created {
            if node.culled {
                self.cull_frames_in(key, hidden, origin);
            }
            return;
        }
        let hidden = hidden || self.layout.displays_none(layout);
        if hidden {
            self.layout.emitted(layout);
            self.nodes[key as usize].emitted = None;
            if self.nodes[key as usize].rare().follow.is_some() {
                self.laid_follower(key, None, false, (0.0, 0.0));
            }
            self.set_frame(key, Bounds::default());
            // A cell's views get their frames back when its list places it
            // again (`Core::update_list`), which emits them only for a
            // `relaid` cell: a clean cell whose list keeps its cross size
            // while hidden (a box of a fixed width) can skip layout.
            if self.nodes[key as usize].kind == Kind::Cell {
                self.nodes[key as usize].relaid = true;
            }
            // An input's field would still show at its former content box
            // where a platform does not clip a view's children (a browser),
            // so it gets none either.
            let node = &mut self.nodes[key as usize];
            if let Some(input) = node.input.as_mut()
                && input.content.is_some_and(|c| c != Bounds::default())
            {
                input.content = Some(Bounds::default());
                self.mount.push(MountItem::InputContent {
                    id: node.id,
                    content: Bounds::default(),
                });
            }
            if self.nodes[key as usize].kind.is_container() {
                let children = std::mem::take(&mut self.nodes[key as usize].children);
                for &child in &children {
                    if !self.nodes[child as usize].is_layout_root() {
                        self.emit_frames_in(child, true, origin);
                    }
                }
                self.nodes[key as usize].children = children;
            }
            if self.nodes[key as usize].kind == Kind::Text {
                self.emit_attached_frames(key, true);
            }
            return;
        }
        let node = &self.nodes[key as usize];
        let unrounded = *self.layout.unrounded_layout(layout);
        let ratio = self.frame_ratio();
        // A scroll that moves a table's rows walks the rows' origin, not
        // each cell.
        if self.frames_stand(key, layout, origin, ratio) {
            self.nodes[key as usize].emitted = Some((origin, ratio));
            return;
        }
        self.layout.emitted(layout);
        // A scroll view's bar is not mirrored: it sits over the viewport,
        // not in the content.
        let FrameGeometry {
            escaping,
            containing,
            rounded: l,
            mut frame,
            selection_margins,
        } = self.frame_geometry(key, layout, &unrounded, origin, ratio, !node.decoration);
        let inner = Origin::of(
            taffy::Point {
                x: containing.at.x + unrounded.location.x,
                y: containing.at.y + unrounded.location.y,
            },
            unrounded.size,
            ratio,
        );
        if node.is_overlay() {
            frame.origin = self.overlay_origin(key, frame);
        }
        // A multiline input's bar: over it, laid out on its own.
        let beside = self.nodes[key as usize].rare().beside;
        if beside != NO_KEY {
            frame.origin = self.nodes[beside as usize].frame.origin;
        } else if self.nodes[key as usize].decoration {
            // A scroll view's bar is laid out on its own, at no location:
            // `origin` is where it sits in the viewport (its
            // `scrollbar_inset`, [`Core::layout_scrollbars`]).
            let offset = Origin::default().to(origin, ratio);
            frame.origin.x.0 += offset.x;
            frame.origin.y.0 += offset.y;
        } else {
            let border = self.drawn_header_border(key);
            if border.left != Points::ZERO || border.top != Points::ZERO {
                frame.origin.x.0 += border.left.0;
                frame.origin.y.0 += border.top.0;
            }
        }
        if self.nodes[key as usize].rare().follow.is_some() {
            // Its frame along the main axis is the element's it follows,
            // laid out by now or not: placed once every frame is out.
            let column = self.layout.parent(layout).is_some_and(|p| {
                let style = self.layout.style(p);
                style.display == taffy::Display::Flex
                    && matches!(
                        style.flex_direction,
                        taffy::FlexDirection::Column | taffy::FlexDirection::ColumnReverse
                    )
            });
            let m = unrounded.margin;
            let margins = if column {
                (round(m.top, ratio.height), round(m.bottom, ratio.height))
            } else {
                (round(m.left, ratio.width), round(m.right, ratio.width))
            };
            self.laid_follower(key, Some(frame), column, margins);
        } else {
            self.set_frame(key, frame);
        }
        self.sync_cell_style(key, layout, &unrounded);
        self.sync_focus_ring(key);
        let kind = self.nodes[key as usize].kind;
        if kind == Kind::Input {
            let content = content_box(&l);
            let node = &mut self.nodes[key as usize];
            let input = node.input.as_mut().expect("input state");
            if input.content != Some(content) {
                input.content = Some(content);
                self.mount.push(MountItem::InputContent {
                    id: node.id,
                    content,
                });
            }
            if node.events.contains(EventKind::ContentSizeChange) {
                self.report_content_size(key, content.size.width.0);
            }
        }
        if kind == Kind::Text {
            // Its padding or border can change where its lines go in a frame
            // that stays (a box of a fixed width), which `set_frame` leaves.
            if let Some(LeafContext::Text(cx)) = self.layout.get_node_context(layout)
                && cx.content_box != content_box(&l)
            {
                self.queue_text(key);
            }
            if self.nodes[key as usize].rare().selection_margins != selection_margins {
                let node = &mut self.nodes[key as usize];
                node.rare_mut().selection_margins = selection_margins;
                let id = node.id;
                let props = node.mounted_props();
                self.mount.push(MountItem::ViewProps { id, props });
            }
            self.emit_attached_frames(key, false);
        }
        if kind == Kind::Scroll {
            let (horizontal, centers) = self.nodes[key as usize]
                .scroll
                .as_ref()
                .map_or((false, false), |s| {
                    (s.horizontal, centers_content(&s.behavior))
                });
            self.set_scroll_content(key, scroll_extent(&l, horizontal, centers));
        }
        // List cells are positioned by `update_lists`, roots by
        // `layout_roots`.
        let mut escapes = escaping;
        if kind.is_container() && kind != Kind::List {
            let children = std::mem::take(&mut self.nodes[key as usize].children);
            for &child in &children {
                if !self.nodes[child as usize].is_layout_root() {
                    self.emit_frames_in(child, false, inner);
                    escapes |= self.nodes[child as usize].escapes;
                }
            }
            self.nodes[key as usize].children = children;
            self.update_overflow(key);
        }
        let node = &mut self.nodes[key as usize];
        node.escapes = escapes;
        node.emitted = Some((origin, ratio));
    }

    /// Emits the frames of text block `key`'s inline attachments.
    pub(super) fn emit_attached_frames(&mut self, key: Key, hidden: bool) {
        if self.nodes[key as usize].rare().attached.is_empty() {
            return;
        }
        let attached = self.nodes[key as usize]
            .rare
            .as_deref_mut()
            .map(|r| std::mem::take(&mut r.attached))
            .unwrap_or_default();
        for &id in &attached {
            if let Ok(a) = self.key(id) {
                self.emit_attachment_frames(a, hidden);
            }
        }
        self.nodes[key as usize].set_rare(attached, |r| &mut r.attached);
    }

    /// Emits the frames inside inline attachment `key` (and its own content
    /// box when it is an input); [`Core::place_attachments`] places `key`'s
    /// own frame on its glyph placeholder once its text block makes its
    /// final layout, while a `hidden` block zeroes `key` too.
    pub(super) fn emit_attachment_frames(&mut self, key: Key, hidden: bool) {
        if hidden {
            self.emit_frames_in(key, true, Origin::default());
            return;
        }
        let node = &self.nodes[key as usize];
        let Some(layout) = node.layout else { return };
        if !node.created {
            return;
        }
        if self.layout.displays_none(layout) {
            self.layout.emitted(layout);
            self.nodes[key as usize].emitted = None;
            let node = &mut self.nodes[key as usize];
            if let Some(input) = node.input.as_mut()
                && input.content.is_some_and(|c| c != Bounds::default())
            {
                input.content = Some(Bounds::default());
                self.mount.push(MountItem::InputContent {
                    id: node.id,
                    content: Bounds::default(),
                });
            }
            if self.nodes[key as usize].kind.is_container() {
                let children = std::mem::take(&mut self.nodes[key as usize].children);
                for &child in &children {
                    if !self.nodes[child as usize].is_layout_root() {
                        self.emit_frames_in(child, true, Origin::default());
                    }
                }
                self.nodes[key as usize].children = children;
            }
            return;
        }
        let unrounded = *self.layout.unrounded_layout(layout);
        let ratio = self.frame_ratio();
        if self.frames_stand(key, layout, Origin::default(), ratio) {
            self.nodes[key as usize].emitted = Some((Origin::default(), ratio));
            return;
        }
        self.layout.emitted(layout);
        let l = rounded(&unrounded, Origin::default(), ratio);
        let inner = Origin::of(unrounded.location, unrounded.size, ratio);
        let kind = self.nodes[key as usize].kind;
        if kind == Kind::Input {
            let content = content_box(&l);
            let node = &mut self.nodes[key as usize];
            let input = node.input.as_mut().expect("input state");
            if input.content != Some(content) {
                input.content = Some(content);
                self.mount.push(MountItem::InputContent {
                    id: node.id,
                    content,
                });
            }
            if node.events.contains(EventKind::ContentSizeChange) {
                self.report_content_size(key, content.size.width.0);
            }
        }
        let mut escapes = false;
        if kind.is_container() && kind != Kind::List {
            let children = std::mem::take(&mut self.nodes[key as usize].children);
            for &child in &children {
                if !self.nodes[child as usize].is_layout_root() {
                    self.emit_frames_in(child, false, inner);
                    escapes |= self.nodes[child as usize].escapes;
                }
            }
            self.nodes[key as usize].children = children;
        }
        let node = &mut self.nodes[key as usize];
        node.escapes = escapes;
        node.emitted = Some((Origin::default(), ratio));
    }

    /// Whether the frames of `key`'s subtree, last emitted from where its
    /// containing block was then ([`Node::emitted`]), stand now that it is
    /// at `origin`: nothing in the subtree was laid out anew and its origin
    /// moved by whole device pixels (or not at all), its edges as they
    /// were, so every frame in it, relative to its parent, rounds as it
    /// did. Not when a view in it is placed in a containing block above it,
    /// when it is an overlay or a scroll view's bar (placed on their own),
    /// or when its parent mirrors it (right to left).
    pub(super) fn frames_stand(
        &self,
        key: Key,
        layout: LayoutId,
        origin: Origin,
        ratio: taffy::Size<f32>,
    ) -> bool {
        let node = &self.nodes[key as usize];
        !self.layout.stale(layout)
            && !node.escapes
            && !node.is_overlay()
            && !node.decoration
            && !self.nodes.get(node.parent as usize).is_some_and(|p| p.rtl)
            && node.emitted.is_some_and(|(at, r)| {
                let moved = |a: f32, b: f32, ratio: f32| {
                    let d = (a - b) * ratio;
                    d == d.round()
                };
                r == ratio
                    && at.back == origin.back
                    && moved(origin.at.x, at.at.x, ratio.width)
                    && moved(origin.at.y, at.at.y, ratio.height)
            })
    }

    /// In a terminal, mounts node `key` without the borders its layout
    /// `l` gives no Cell (`Node::cell_border`) and with whether that layout
    /// shows its label (`Node::cell_label`), again when either changes;
    /// off a terminal, with its borders as styled again and no label.
    pub(super) fn sync_cell_style(&mut self, key: Key, layout: LayoutId, l: &taffy::Layout) {
        let w = self.nodes[key as usize].view_style.borders.widths;
        let styled = [w.top, w.right, w.bottom, w.left]
            .iter()
            .any(|&v| v > Points::ZERO);
        // Only a bordered view's style changes.
        let sides = self.layout.grid().filter(|_| styled).map(|_| {
            let b = l.border;
            [b.top, b.right, b.bottom, b.left]
                .iter()
                .enumerate()
                .fold(0u8, |m, (bit, &v)| m | (u8::from(v > 0.0) << bit))
        });
        let label = self.layout.labelled(layout);
        let node = &mut self.nodes[key as usize];
        if node.rare().cell_border == sides && node.rare().cell_label == label {
            return;
        }
        node.set_rare(sides, |r| &mut r.cell_border);
        node.set_rare(label, |r| &mut r.cell_label);
        let id = node.id;
        let style = self.mounted_view_style(key);
        self.mount.push(MountItem::ViewStyle { id, style });
    }

    /// Queues node `key`'s frame for its layout listeners once it was laid
    /// out: a listener added after layout still learns the frame.
    pub(super) fn report_frame(&mut self, key: Key) {
        let node = &self.nodes[key as usize];
        if !node.frame.origin.x.0.is_nan() {
            self.events.push(crate::element::JsEvent::Event(
                node.id,
                EventKind::Layout,
                EventPayload::Layout(node.frame),
            ));
        }
    }

    pub(super) fn set_frame(&mut self, key: Key, frame: Bounds<Points>) {
        let node = &mut self.nodes[key as usize];
        if node.frame != frame {
            let resized = node.frame.size != frame.size;
            let has_fractions = node.view_style.transform.has_fractions();
            node.frame = frame;
            self.outer_geometry_changed = true;
            if has_fractions && resized {
                self.sync_reclaim_self(key);
            }
            self.cull_epoch += 1;
            self.invalidate_parent_column(key);
            self.note_resized(key, resized);
            // What views follow may have moved.
            self.follow_changed |= !self.followers.is_empty();
            let node = &self.nodes[key as usize];
            let (id, is_text) = (node.id, node.kind == Kind::Text);
            if node.events.contains(EventKind::Layout) {
                self.events.push(crate::element::JsEvent::Event(
                    id,
                    EventKind::Layout,
                    EventPayload::Layout(frame),
                ));
            }
            if node.created {
                self.mount.push(MountItem::Frame { id, frame });
            }
            let node = &self.nodes[key as usize];
            // A list's cell moved: the logical order goes by where cells are.
            if self.track_tree_order
                && node.parent != NO_KEY
                && self.nodes[node.parent as usize].list.is_some()
            {
                self.tree_order_changed = true;
            }
            let node = &self.nodes[key as usize];
            // Translations by a fraction of the size follow it, and so does
            // the perspective of its parent, seen from the parent's center.
            let parent_perspective = self.perspective_steps(key) > 0;
            if node.created && (node.view_style.transform.has_fractions() || parent_perspective) {
                let style = self.mounted_view_style(key);
                self.mount.push(MountItem::ViewStyle { id, style });
            }
            if node.rare().child_perspective.is_some() {
                // Its center moved for its children.
                let children = node.children.clone();
                for c in children {
                    self.mark(c, dirty::VIEW);
                }
            }
            if is_text {
                self.queue_text(key);
            }
            // A view box fits into the new size.
            let node = &self.nodes[key as usize];
            if node.kind == Kind::Canvas
                && node
                    .rare()
                    .drawing
                    .as_ref()
                    .is_some_and(|d| d.fit().is_some())
            {
                self.fitted_pending.push(key);
            }
        }
    }
}
