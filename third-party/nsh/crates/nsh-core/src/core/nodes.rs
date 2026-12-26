//! Node keys, allocation, aliases, creation and retagging.

use super::*;

impl<M: TextEngine> Core<M> {
    #[inline]
    pub(super) fn key(&self, id: NodeId) -> Result<Key, ApplyError> {
        match self.slots.get(id as usize) {
            Some(&k) => Ok(k),
            None => Err(ApplyError::UnknownNode(id)),
        }
    }

    pub(super) fn check_id_range(&self, id: NodeId) -> Result<(), ApplyError> {
        if id as usize > self.admitted_id_extent.saturating_add(self.max_nodes) {
            return Err(ApplyError::IdOutOfRange(id));
        }
        Ok(())
    }

    pub(super) fn insert_key(&mut self, idx: usize, key: Key) {
        self.slots.insert(idx, key);
        self.admitted_id_extent = self.admitted_id_extent.max(self.slots.extent());
    }

    pub(super) fn alloc(&mut self, id: NodeId, kind: Kind) -> Result<Key, ApplyError> {
        let idx = id as usize;
        if self.nodes.len().saturating_add(self.runs.len()) >= self.max_nodes {
            return Err(ApplyError::TooManyNodes(self.max_nodes));
        }
        self.check_id_range(id)?;
        if self.slots.contains(idx) || self.runs.contains_key(&id) {
            return Err(ApplyError::DuplicateNode(id));
        }
        let key = self.nodes.insert(Node::new(id, kind, &self.base_inherited)) as Key;
        if self.hot_updates
            && let Some(input) = self.nodes[key as usize].input.as_mut()
        {
            input.reports_selection = true;
        }
        self.insert_key(idx, key);
        self.unparented_nodes += 1;
        self.newly_unparented.push((key, id));
        // An overlay's explicit anchor may name this id for the first time.
        self.note_explicit_anchor_id(id, false);
        Ok(key)
    }

    /// Makes `alias` another name of node `id`: a component whose view's
    /// root is another component makes that one on its own host, under a
    /// name of its own (the nested component's host), with no node of its
    /// own. What the core sends names the node by its own id.
    pub(super) fn alias(&mut self, alias: NodeId, id: NodeId) -> Result<(), ApplyError> {
        let key = self.key(id)?;
        let idx = alias as usize;
        self.check_id_range(alias)?;
        if self.slots.contains(idx) {
            return Err(ApplyError::DuplicateNode(alias));
        }
        self.insert_key(idx, key);
        // An overlay's explicit anchor may name this alias for the first time.
        self.note_explicit_anchor_id(alias, true);
        Ok(())
    }

    /// Whether `id` is another name of a node ([`Self::alias`]).
    pub(super) fn is_alias(&self, id: NodeId) -> bool {
        self.key(id).is_ok_and(|k| self.nodes[k as usize].id != id)
    }

    /// Forgets alias `id` (its node stays).
    pub(super) fn unalias(&mut self, id: NodeId) {
        if self.is_alias(id) {
            self.slots.remove(id as usize);
            self.note_explicit_anchor_id(id, false);
        }
    }

    /// The id node `id` has natively (another for an alias).
    pub(super) fn native_id(&self, id: NodeId) -> NodeId {
        self.key(id).map_or(id, |k| self.nodes[k as usize].id)
    }

    pub(super) fn create(&mut self, id: NodeId, tag: Tag) -> Result<(), ApplyError> {
        let kind = Kind::of(tag);
        let key = self.alloc(id, kind)?;
        let layout = self
            .layout
            .new_default_leaf(leaf_context(kind, self.merge_paint_spans()));
        self.layout.set_tag(layout, key);
        self.nodes[key as usize].layout = Some(layout);
        self.take_shader_role(key, tag);
        self.sync_grid_role(key);
        self.became(key);
        Ok(())
    }

    /// Shader node `key`, just made or retagged a `tag`, draws as that
    /// element does.
    fn take_shader_role(&mut self, key: Key, tag: Tag) {
        use crate::shader::ShaderRole as R;
        let Some(role) = shader_role(tag) else {
            return;
        };
        let node = &mut self.nodes[key as usize];
        node.rare
            .as_deref_mut()
            .and_then(|r| r.shader.as_mut())
            .expect("a shader node")
            .role = role;
        let layout = node.layout.expect("a shader has a layout");
        // A screen's effect takes no space: the surface is its box. A style
        // set on the view it was before stands, as one set after would; the
        // direction is its parent's, not a style.
        let mut unstyled = crate::style::unstyled_layout();
        unstyled.direction = self.layout.style(layout).direction;
        if matches!(role, R::Screen | R::ScreenTransition) && *self.layout.style(layout) == unstyled
        {
            let mut style = unstyled;
            style.position = taffy::Position::Absolute;
            style.size = taffy::Size {
                width: taffy::Dimension::length(0.0),
                height: taffy::Dimension::length(0.0),
            };
            self.layout.set_style(layout, style);
        }
    }

    /// A web view on a platform that shows none fails at once (`onError`
    /// with `code` `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`). Always reported:
    /// the `onError` listener is set after the node is made.
    pub(super) fn web_view_unavailable(&mut self, id: NodeId) {
        self.events.push(crate::element::JsEvent::Event(
            id,
            EventKind::Error,
            EventPayload::Map(vec![
                (
                    "message",
                    PayloadValue::Str("web views are not available on this platform".into()),
                ),
                (
                    "code",
                    PayloadValue::Str(crate::element::codes::UNAVAILABLE.into()),
                ),
            ]),
        ));
    }

    /// Whether node `key` is a control: a view with a control's
    /// accessibility role, one that takes presses, or a text input. On a
    /// grid surface a control is laid out one line of its content high
    /// ([`grid`]).
    pub(super) fn is_control(&self, key: Key) -> bool {
        use crate::AccessibilityRole as R;
        let node = &self.nodes[key as usize];
        node.kind == Kind::Input
            || (!node.inline && pressable(node.events))
            || node.props.as_ref().is_some_and(|p| {
                matches!(
                    p.accessibility.role,
                    R::Button
                        | R::ImageButton
                        | R::Link
                        | R::Search
                        | R::Textbox
                        | R::Checkbox
                        | R::Radio
                        | R::Switch
                        | R::Tab
                        | R::Menuitem
                        | R::MenuItemCheckbox
                        | R::MenuItemRadio
                        | R::Option
                        | R::Combobox
                        | R::Adjustable
                        | R::Spinbutton
                )
            })
    }

    /// What a terminal's layout takes from node `key` besides its style
    /// ([`terminal_layout::Role`]): whether it is a control
    /// ([`Self::is_control`]), a text, a scroll view, and whether a
    /// terminal leaves it out: what it cannot show at an icon's size is
    /// left out, never emulated (icon-sized videos, web views, shaders and
    /// canvases) and glyph-sized images; larger, they keep their box.
    pub(super) fn grid_role(&self, key: Key) -> terminal_layout::Role {
        let kind = self.nodes[key as usize].kind;
        let left_out = match kind {
            // A native component draws itself where the platform
            // registered one, and is blank where it did not.
            Kind::Image => terminal_layout::LeftOut::Picture,
            Kind::Video
            | Kind::WebView
            | Kind::PluginSurface
            | Kind::Shader
            | Kind::GpuView
            | Kind::Canvas => terminal_layout::LeftOut::IfIcon,
            _ => terminal_layout::LeftOut::No,
        };
        let control = self.is_control(key);
        // A control's label in columns (a wide character takes two): what it shows
        // when all its content is left out (an icon button).
        let popup = control
            && self.nodes[key as usize].props.as_ref().is_some_and(|p| {
                p.accessibility.state.expanded.is_some() && p.accessibility.state.has_popup
            });
        let (label, word) = control
            .then(|| self.nodes[key as usize].props.as_ref())
            .flatten()
            .map_or((0, 0), |p| {
                let cols = |t: &str| terminal_layout::columns(t).min(u16::MAX as usize) as u16;
                let name = p
                    .accessibility
                    .label
                    .as_deref()
                    .map(str::trim)
                    .filter(|l| !l.is_empty());
                match (p.accessibility.state.expanded, name) {
                    // A disclosure shows whether it is open, `▸` or `▾`,
                    // and a popup's trigger with no name which way it
                    // opens, `▾` or `▴`, in place of its label.
                    (Some(_), _) if !popup => (1, 1),
                    (Some(_), None) => (1, 1),
                    // Another popup's trigger shows its name, then the
                    // arrow (`Merge options ▾`), or the arrow alone where
                    // words beside it name it (`terminal_layout`'s
                    // `arrow_only`).
                    (Some(_), Some(l)) => {
                        let first = l.split_whitespace().next().unwrap_or("");
                        (cols(l).saturating_add(2), cols(first).saturating_add(2))
                    }
                    (None, l) => l.map_or((0, 0), |l| {
                        (cols(l), cols(l.split_whitespace().next().unwrap_or("")))
                    }),
                }
            });
        let node = &self.nodes[key as usize];
        let view = &node.view_style;
        let c = view.corner_radius;
        let radius = [c.top_left, c.top_right, c.bottom_right, c.bottom_left]
            .into_iter()
            .map(|r| r.unwrap_or(view.border_radius).0)
            .fold(0.0, f32::max);
        let w = view.borders.widths;
        let border_color = [w.top, w.right, w.bottom, w.left]
            .iter()
            .position(|&v| v > Points::ZERO)
            .map_or(crate::Color::TRANSPARENT, |i| view.borders.colors[i]);
        // A text's characters other than white space, which an absolute
        // box pinned over it would hide.
        let glyphs = kind == Kind::Text
            && node
                .layout
                .and_then(|l| self.layout.get_node_context(l))
                .is_some_and(|cx| match cx {
                    LeafContext::Text(cx) => cx.text.text.chars().any(|ch| !ch.is_whitespace()),
                    _ => false,
                });
        // A text with a letter or a digit: a word, not a mark.
        let worded = kind == Kind::Text
            && node
                .layout
                .and_then(|l| self.layout.get_node_context(l))
                .is_some_and(|cx| match cx {
                    LeafContext::Text(cx) => cx.text.text.chars().any(char::is_alphanumeric),
                    _ => false,
                });
        // A text of limited lines, cut short with `…` when it has no room.
        let clamped = kind == Kind::Text
            && node
                .layout
                .and_then(|l| self.layout.get_node_context(l))
                .is_some_and(|cx| match cx {
                    LeafContext::Text(cx) => cx.text.max_lines > 0,
                    _ => false,
                });
        let disclosure = control
            && self.nodes[key as usize].props.as_ref().is_some_and(|p| {
                p.accessibility.state.expanded.is_some() && !p.accessibility.state.has_popup
            });
        // A text that shows a disclosure's mark itself (`▸ Storage`).
        let marked = kind == Kind::Text
            && node
                .layout
                .and_then(|l| self.layout.get_node_context(l))
                .is_some_and(|cx| match cx {
                    LeafContext::Text(cx) => {
                        cx.text.text.trim_start().starts_with(['▸', '▾', '▹', '▿'])
                    }
                    _ => false,
                });
        terminal_layout::Role {
            control,
            label,
            word,
            popup,
            disclosure,
            marked,
            text: matches!(kind, Kind::Text | Kind::Input),
            scroll: matches!(kind, Kind::Scroll | Kind::List),
            root: key == self.root,
            fills: matches!(kind, Kind::Screen | Kind::Modal),
            safe_bottom: node.rare().env.as_deref().is_some_and(|(env, insets)| {
                env.padding[2] == Some(crate::style::EnvVar::SafeAreaInsetBottom)
                    && insets[0].bottom > Points::ZERO
            }),
            sized: matches!(
                kind,
                Kind::Native
                    | Kind::List
                    | Kind::Image
                    | Kind::Video
                    | Kind::WebView
                    | Kind::PluginSurface
                    | Kind::Shader
                    | Kind::GpuView
            ),
            input: kind == Kind::Input,
            glyphs,
            worded,
            clamped,
            radius,
            fill: node.rare().resting_fill.unwrap_or(view.background_color),
            interactive: {
                let events = self.nodes[key as usize].events;
                pressable(events) || HANDLED.iter().any(|&e| events.contains(e))
            },
            animated_fill: self.nodes[key as usize]
                .rare()
                .animated
                .iter()
                .any(|(p, _)| matches!(p, AnimationProp::BackgroundColor)),
            border_color,
            splitter: match view.cursor {
                // Every horizontal or vertical resize cursor, as when
                // they all were the dividers' (#4535).
                crate::Cursor::ColResize
                | crate::Cursor::EwResize
                | crate::Cursor::EResize
                | crate::Cursor::WResize => terminal_layout::Splitter::Columns,
                crate::Cursor::RowResize
                | crate::Cursor::NsResize
                | crate::Cursor::NResize
                | crate::Cursor::SResize => terminal_layout::Splitter::Rows,
                _ => terminal_layout::Splitter::No,
            },
            left_out,
            overlay: kind == Kind::Overlay,
            meter: node.props.as_ref().is_some_and(|p| {
                p.accessibility.role == crate::element::AccessibilityRole::Progressbar
            }),
            // The platform's indicator: none where the app hides it or
            // its own built-in bar takes its place.
            indicator: match node.scroll.as_deref() {
                Some(scroll)
                    if scroll.scrollbar != crate::ScrollbarSetting::Hidden
                        && scroll.bar.is_none() =>
                {
                    if scroll.horizontal {
                        terminal_layout::Indicator::Horizontal
                    } else {
                        terminal_layout::Indicator::Vertical
                    }
                }
                _ => terminal_layout::Indicator::No,
            },
        }
    }

    /// Tells the layout what its grid takes from node `key`
    /// ([`Self::grid_role`]).
    pub(super) fn sync_grid_role(&mut self, key: Key) {
        if terminal_layout::Grid::SUPPORTED
            && let Some(layout) = self.nodes[key as usize].layout
        {
            let was_hidden = self.layout.displays_none(layout);
            let role = self.grid_role(key);
            if self.layout.set_role(layout, role) {
                self.needs_layout = true;
                self.sync_layout_hidden(key, was_hidden);
            }
        }
    }

    #[inline]
    pub(super) fn sync_layout_hidden(&mut self, key: Key, was_hidden: bool) {
        let node = &self.nodes[key as usize];
        if node.created
            && node
                .layout
                .is_some_and(|l| self.layout.displays_none(l) != was_hidden)
        {
            self.mark(key, dirty::VIEW);
        }
    }

    /// What a node of its kind needs once made.
    pub(super) fn became(&mut self, key: Key) {
        let kind = self.nodes[key as usize].kind;
        if kind.derives_layout() {
            let style = self.nodes[key as usize]
                .layout
                .map(|l| self.layout.style(l).clone())
                .unwrap_or_else(crate::style::unstyled_layout);
            self.nodes[key as usize].rare_mut().base_layout = Some(Box::new(style));
        }
        let node = &mut self.nodes[key as usize];
        if kind == Kind::Text {
            node.dirty |= dirty::TEXT_BUILD;
        }
        if kind == Kind::List {
            self.lists.push(key);
        }
        if matches!(kind, Kind::Scroll | Kind::List | Kind::Input)
            && self.builtin_scrollbars.is_some()
        {
            self.scrollbars_pending.push(key);
        }
        if kind.is_root() && kind != Kind::Overlay {
            self.add_root(key);
        }
        if kind == Kind::Input {
            self.measure_input(key);
        }
        if kind == Kind::Overlay
            && let Some(layout) = self.nodes[key as usize].layout
        {
            self.overlay_made(key, layout);
        }
        if kind == Kind::WebView && !self.components.environment.web_views {
            self.web_view_unavailable(self.nodes[key as usize].id);
        }
        self.sync_reclaim_self(key);
        self.sync_layout_style(key);
    }

    /// Registers a non-overlay layout root (`Screen`, `Modal`, `HeaderItem`,
    /// `InputAccessory`) with an O(1) back-index in [`RootState::root_slot`].
    pub(super) fn add_root(&mut self, key: Key) {
        let slot = self.roots.len();
        self.roots.push(key);
        let node = &mut self.nodes[key as usize];
        if let Some(root) = node.root.as_mut() {
            root.root_slot = Some(slot);
        }
        if node.kind == Kind::Modal {
            self.modal_count += 1;
            self.modals_dirty = true;
        }
    }

    /// Removes a non-overlay layout root from [`Self::roots`] in O(1).
    pub(super) fn remove_root_slot(&mut self, slot: usize, is_modal: bool) {
        if slot < self.roots.len() {
            self.roots.swap_remove(slot);
            if let Some(&moved) = self.roots.get(slot)
                && let Some(root) = self.nodes[moved as usize].root.as_mut()
            {
                root.root_slot = Some(slot);
            }
        }
        if is_modal {
            self.modal_count -= 1;
            self.modals_dirty = true;
        }
    }

    /// Node `id`, a view no child is in yet, becomes a `tag` (a component's
    /// root of another kind on its host): as if it had been made one. Only
    /// while its native view is not sent yet (it was made in this batch);
    /// whether it did.
    pub(super) fn retag(&mut self, id: NodeId, tag: Tag) -> bool {
        let Ok(key) = self.key(id) else {
            return false;
        };
        self.flush_detached_node(key);
        let kind = Kind::of(tag);
        let node = &self.nodes[key as usize];
        if node.kind == kind {
            return true;
        }
        let id = node.id;
        if node.kind != Kind::View || !node.children.is_empty() {
            return false;
        }
        let was_created = node.created;
        if was_created && !self.made_in_this_batch(id) {
            return false;
        }
        let parent = self.nodes[key as usize].parent;
        if parent != NO_KEY {
            self.flush_detached_node(parent);
        }
        let node = &self.nodes[key as usize];
        // When neither layout-root nor inline placement changes, update the
        // node and its layout context in place instead of unlinking and
        // reinserting it into its parent's child vectors (O(N) shifts each).
        let in_place = parent != NO_KEY
            && !kind.is_root()
            && !node.inline
            && !node.is_layout_root()
            && !node.is_overlay()
            && self.nodes[parent as usize].kind != Kind::Text
            && self.nodes[parent as usize].list.is_none();
        let at = (!in_place && parent != NO_KEY).then(|| {
            let i = self.retag_child_pos(parent, key);
            let siblings = &self.nodes[parent as usize].children;
            let next = siblings.get(i + 1).map(|&c| self.nodes[c as usize].id);
            (self.nodes[parent as usize].id, next)
        });
        if !in_place && parent != NO_KEY {
            self.unlink_inner(key, false, false, false);
        } else if parent != NO_KEY
            && self.nodes[parent as usize]
                .positional
                .has(Positional::CHILDREN)
        {
            self.positional_parents.remove(&parent);
        }
        // Its `Create` and `Insert` so far go, with the other retagged
        // views' in one pass ([`Self::drop_retagged`]).
        if was_created {
            let retags = self.retags.get_or_insert_default();
            retags.made.remove(&id);
            retags.retagged.insert(id, self.mount.len());
        }
        self.invalidate_parent_column(key);
        // The kind's own state and layout.
        let fresh = Node::new(id, kind, &self.base_inherited);
        let node = &mut self.nodes[key as usize];
        node.created = false;
        if !in_place {
            node.inline = false;
        }
        node.kind = kind;
        node.scroll = fresh.scroll;
        node.list = fresh.list;
        node.input = fresh.input;
        node.root = fresh.root;
        // Its classes say what it tracks once it has some.
        if node.classes.is_none() {
            node.tracked = fresh.tracked;
        }
        let fresh = fresh.rare.map(|r| *r).unwrap_or_default();
        if node.rare.is_some()
            || fresh.image.is_some()
            || fresh.control.is_some()
            || fresh.component.is_some()
            || fresh.shader.is_some()
        {
            let rare = node.rare_mut();
            rare.image = fresh.image;
            rare.control = fresh.control;
            rare.component = fresh.component;
            rare.shader = fresh.shader;
        }
        let layout = node.layout.expect("a view has a layout");
        if let Some(pos) = self.source_texts.iter().position(|&k| k == key) {
            self.source_texts.swap_remove(pos);
        }
        self.text_sources.remove(&key);
        // What it passes on follows its kind (a text passes on its color,
        // alignment and indent only).
        self.repass(key);
        self.note_explicit_anchor_id(id, false);
        self.layout
            .set_node_context(layout, leaf_context(kind, self.merge_paint_spans()));
        self.take_shader_role(key, tag);
        self.became(key);
        // A native component made in its place reads its style's accent.
        self.sync_accent(key);
        // What a terminal's layout takes from its kind (a scroll view's
        // unbounded content), as if it had been made one.
        self.sync_grid_role(key);
        if in_place {
            if let Some(parent_layout) = self.nodes[parent as usize].layout
                && self.layout.is_boundary(layout)
            {
                self.layout.mark_dirty(parent_layout);
            }
            self.needs_layout = true;
            self.key_content_changed(parent);
            self.tree_order_changed |= self.track_tree_order;
            self.tab_places_stale = true;
            self.outer_moved |= !self.parent_lists.is_empty() && self.may_hold_page_list(key);
            self.sticky_changed |= !self.sticky_nodes.is_empty();
            if !self.pictured.is_empty() {
                self.unlinked_from.push(self.nodes[parent as usize].id);
            }
            if self.nodes[parent as usize]
                .rare()
                .child_perspective
                .is_some()
            {
                self.mark(key, dirty::VIEW | dirty::ANIMATION);
            }
            if self.nodes[parent as usize].created
                && !{
                    let scope = self.cull_scope(parent);
                    self.hold_back(scope, key)
                }
            {
                self.ensure_created(key);
                let pos = self.retag_child_pos(parent, key);
                self.note_created_child(parent, key, pos);
                let before = self.native_before_at(parent, key, pos);
                self.mount.push(MountItem::Insert {
                    parent: self.nodes[parent as usize].id,
                    child: id,
                    before,
                });
            }
        } else if let Some((parent, before)) = at {
            let _ = self.insert(parent, id, before);
        }
        true
    }

    /// Index of `child` in `parent`'s children during [`Self::retag`], using
    /// a sequential hint first and building a per-parent index map lazily for
    /// large containers whose children are retagged out of order.
    pub(super) fn retag_child_pos(&mut self, parent: Key, child: Key) -> usize {
        const MAP_MIN: usize = 64;
        let children = &self.nodes[parent as usize].children;
        let len = children.len();
        if let Some(retags) = self.retags.as_deref_mut() {
            if let Some(map) = retags.child_pos.get(&parent)
                && let Some(&pos) = map.get(&child)
                && children.get(pos) == Some(&child)
            {
                retags.last_pos = Some((parent, pos));
                return pos;
            }
            if let Some((last_parent, last_pos)) = retags.last_pos
                && last_parent == parent
            {
                for candidate in [
                    last_pos.checked_add(1),
                    last_pos.checked_sub(1),
                    len.checked_sub(1),
                ]
                .into_iter()
                .flatten()
                {
                    if children.get(candidate) == Some(&child) {
                        retags.last_pos = Some((parent, candidate));
                        return candidate;
                    }
                }
            }
        }
        if let Some(last) = len.checked_sub(1)
            && children[last] == child
        {
            self.retags.get_or_insert_default().last_pos = Some((parent, last));
            return last;
        }
        if children.first() == Some(&child) {
            self.retags.get_or_insert_default().last_pos = Some((parent, 0));
            return 0;
        }
        if len <= MAP_MIN {
            let (pos, _) = position_from_ends(children, &child).expect("child");
            self.retags.get_or_insert_default().last_pos = Some((parent, pos));
            return pos;
        }
        let mut map = rustc_hash::FxHashMap::with_capacity_and_hasher(len, Default::default());
        let mut found = None;
        for (i, &c) in children.iter().enumerate() {
            map.insert(c, i);
            if c == child {
                found = Some(i);
            }
        }
        let pos = found.expect("child");
        let retags = self.retags.get_or_insert_default();
        retags.child_pos.insert(parent, map);
        retags.last_pos = Some((parent, pos));
        pos
    }

    /// Whether made view `id`'s `Create` is still in the mount items (it was
    /// made in this batch). Each item is looked at once a round of renders,
    /// not once a view.
    pub(super) fn made_in_this_batch(&mut self, id: NodeId) -> bool {
        let retags = self.retags.get_or_insert_default();
        let from = retags.seen;
        retags
            .made
            .extend(self.mount[from..].iter().filter_map(|m| match m {
                MountItem::Create { id, .. } => Some(*id),
                _ => None,
            }));
        retags.seen = self.mount.len();
        let made = retags.made.contains(&id);
        self.retagging(self.mount.len() - from);
        made
    }

    /// Drops the `Create` and `Insert` items the retagged views had before
    /// they took their kind ([`Self::retag`]), in one pass.
    pub(super) fn drop_retagged(&mut self) {
        let Some(retags) = self.retags.as_deref_mut() else {
            return;
        };
        if retags.retagged.is_empty() {
            return;
        }
        let retagged = std::mem::take(&mut retags.retagged);
        let (seen, made) = (retags.seen, &mut retags.made);
        let mut at = 0;
        self.mount.retain(|m| {
            let i = at;
            at += 1;
            let (MountItem::Create { id, .. } | MountItem::Insert { child: id, .. }) = m else {
                return true;
            };
            if retagged.get(id).is_some_and(|&then| i < then) {
                return false;
            }
            if i >= seen && matches!(m, MountItem::Create { .. }) {
                made.insert(*id);
            }
            true
        });
        retags.seen = self.mount.len();
        self.retagging(at);
    }

    /// The round of renders is over: what [`Self::retag`] did goes into
    /// the mount items, and its record of them goes (other steps insert
    /// items among them).
    pub(super) fn end_retags(&mut self) {
        self.drop_retagged();
        #[cfg(test)]
        if self.retags.is_some() {
            let rounds = &self.components.retag_rounds;
            rounds.set(rounds.get() + 1);
        }
        self.retags = None;
    }

    /// Measures input `key` again ([`Core::measure_input_now`]); one whose
    /// view is not made yet as the commit starts, with what it has then:
    /// built out of the tree, it is made, given its value and put under the
    /// views passing it their font first.
    pub(super) fn measure_input(&mut self, key: Key) {
        if self.nodes[key as usize].created {
            self.measure_input_now(key);
        } else {
            self.mark(key, dirty::INPUT_MEASURE);
        }
    }

    /// Rebuilds the text an input is measured with: what it shows while an
    /// input method composes, else its value, else its placeholder, else an
    /// empty line. When the input is already laid out and the new text leaves
    /// every recorded layout measurement unchanged, layout stays clean and
    /// only `onContentSizeChange` (if listened) is queued.
    pub(super) fn measure_input_now(&mut self, key: Key) {
        let node = &self.nodes[key as usize];
        let (Some(input), Some(layout)) = (&node.input, node.layout) else {
            return;
        };
        let shown = input.composing.as_deref().unwrap_or(&input.value);
        let placeholder = shown.is_empty() && !input.config.placeholder.is_empty();
        let multiline = input.config.multiline;
        let text = self.input_text(
            key,
            if placeholder {
                &input.config.placeholder
            } else {
                shown
            },
            placeholder,
        );
        let field = self.input_text(key, FIELD_SAMPLE, false);
        let merge_paint_spans = self.merge_paint_spans();
        let cx = self.text_cx(layout);
        let same = cx.text.layout_eq_for(&text, merge_paint_spans);
        let same_field = cx
            .field
            .as_ref()
            .is_some_and(|f| f.text.layout_eq_for(&field, merge_paint_spans));
        let was_held = cx.held;
        let input = self.nodes[key as usize]
            .input
            .as_mut()
            .expect("input state");
        // A value that reads as the placeholder measures the same, but
        // its content size is the value's: report it even when layout stands.
        if same && same_field && input.placeholder_measured == placeholder {
            return;
        }
        input.placeholder_measured = placeholder;
        let cx = self.text_cx(layout);
        if !same {
            let kept = cx.field.take();
            *cx = TextContext::new_for(Arc::new(text), merge_paint_spans);
            cx.field = kept;
        }
        if !same_field {
            cx.field = Some(Box::new(TextContext::new_for(
                Arc::new(field),
                merge_paint_spans,
            )));
        }
        let node = &self.nodes[key as usize];
        let can_skip = same_field
            && node.created
            && node.input.as_ref().is_some_and(|i| i.content.is_some())
            && self.layout.grid().is_none()
            && !self.displays_none(key)
            && !self.layout.dirty(layout)
            && !was_held;
        if can_skip {
            let uniform_single_line = !multiline
                && self.text_engine.uniform_input_line_height()
                && self.layout.aligned(layout) == layout_tree::Aligned::Edges;
            let unchanged = if same || uniform_single_line {
                true
            } else if self.layout.has_measured(layout) {
                let prepared = self.measure_cache.prepared_layouts.len();
                let measure = leaf_measure(&self.text_engine, &mut self.measure_cache);
                let stands = self.layout.measures_as_before(layout, measure);
                if self.measure_cache.resizing.is_none() {
                    if let Some(LeafContext::Text(cx)) = self.layout.get_node_context_mut(layout) {
                        cx.prepared = None;
                    }
                    self.measure_cache.prepared_layouts.truncate(prepared);
                }
                stands
            } else {
                false
            };
            if unchanged {
                self.queue_input_content_size(key);
                return;
            }
        }
        self.layout.mark_dirty(layout);
        self.needs_layout = true;
    }

    /// `content` in the text style of input `key`, as it is measured.
    pub(super) fn input_text(&self, key: Key, content: &str, placeholder: bool) -> AttributedText {
        let node = &self.nodes[key as usize];
        let multiline = node.input.as_ref().is_some_and(|i| i.config.multiline);
        let mut text = AttributedText {
            max_lines: if multiline { 0 } else { 1 },
            locale: Some(self.components.shaping_locale),
            ..AttributedText::default()
        };
        let mut style = scaled(
            self.inherited_text_style(key).inherit(&node.text_style),
            node.rare().paragraph.font_multiplier(self.font_scale),
            self.font_weight_offset,
        );
        if !placeholder && !self.text_engine.supports_input_font_features() {
            style.font_feature_settings = Default::default();
            style.font_variation_settings = Default::default();
        }
        text.paragraph_strut = Some(style);
        if multiline {
            text.push(&broken_runs(content), style);
        } else {
            text.push(content, style);
        }
        // An empty last line still takes space (a trailing line break, or no
        // text at all).
        if content.is_empty() || (multiline && content.ends_with('\n')) {
            text.push("\u{200b}", style);
        }
        text
    }

    /// `key` holds a slot's content in a Rust component's tree (JS's holder
    /// of a slot or a render, or the node a view wraps its fill in): while
    /// nothing styles its layout and it holds one node, that node is laid
    /// out in its place, as the component's own child (`layout_tree`'s
    /// "holders laid out through"). A list's holder (an `Items` slot) is a
    /// list, laid out as one.
    pub(super) fn lay_out_through(&mut self, key: Key) {
        let node = &self.nodes[key as usize];
        if node.kind == Kind::View
            && let Some(layout) = node.layout
        {
            self.layout.set_holder(layout);
            self.needs_layout = true;
        }
    }
}
