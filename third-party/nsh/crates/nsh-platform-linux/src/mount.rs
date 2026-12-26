//! Applies mount items to the views, in order. Each kind of content has
//! its module ([`crate::text`], [`crate::image`], [`crate::scroll`],
//! [`crate::text_input`], [`crate::navigation`], ...); this file only
//! keeps the view table and the tree.

use std::rc::Rc;

use gtk4::prelude::*;
use nsh_core::{Command, LayoutAnimation, MountItem, NodeId, PointerEvents, ROOT_ID, ViewKind};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{surface::Surface, view::NshView};

/// The views of a surface.
pub(crate) struct Mounter {
    /// Every live view by node id (the root included).
    pub(crate) views: FxHashMap<NodeId, NshView>,
    /// The root view.
    pub(crate) root: NshView,
    /// Animates the frame changes, insertions and removals of the rest of
    /// the batch.
    pub(crate) layout_animation: Option<LayoutAnimation>,
    /// How the content of a view follows its next frame
    /// (`MountItem::FrameContent`): the view, the mode and the size its
    /// children are laid out at.
    frame_content: Option<(
        NodeId,
        nsh_core::SharedResize,
        nsh_core::Size<nsh_core::Points>,
    )>,
    /// The moves views go on with (`MountItem::FrameFrom`), until their next
    /// frames.
    carried: nsh_core::transition::CarriedFrames,
    /// The surface lays out right to left.
    pub(crate) rtl: bool,
    /// The inputs whose value from JS this batch dropped as stale: a
    /// selection JS set with it in the batch is stale too (its offsets are
    /// for the text JS had, not for what the user typed since).
    stale_values: Vec<NodeId>,
    /// Scroll views whose children or sticky list changed in this batch and
    /// need [`crate::scroll::front_sticky`] once the batch is applied.
    dirty_sticky: FxHashSet<NodeId>,
}

impl Mounter {
    pub(crate) fn new(root: NshView) -> Self {
        let mut views = FxHashMap::default();
        views.insert(ROOT_ID, root.clone());
        Mounter {
            views,
            root,
            layout_animation: None,
            frame_content: None,
            carried: Default::default(),
            rtl: false,
            stale_values: Vec::new(),
            dirty_sticky: FxHashSet::default(),
        }
    }

    /// Removes every view but the root.
    pub(crate) fn clear(&mut self) {
        for child in self.root.child_views() {
            child.unparent();
        }
        let root = self.root.clone();
        for (_, view) in self.views.drain() {
            if view != root && view.parent().is_some() {
                view.unparent();
            }
        }
        // A screen effect's or transition's layer is the root's: it goes
        // with the views that mounted it.
        root.state_mut().shader = None;
        self.views.insert(ROOT_ID, root);
        self.layout_animation = None;
        self.frame_content = None;
        self.carried.clear();
        self.dirty_sticky.clear();
    }

    /// The batch is applied.
    pub(crate) fn end_batch(&mut self, surface: &Rc<Surface>) {
        if !self.dirty_sticky.is_empty() {
            for id in self.dirty_sticky.drain() {
                if let Some(view) = self.views.get(&id) {
                    crate::scroll::front_sticky(view);
                }
            }
        }
        self.layout_animation = None;
        self.frame_content = None;
        self.carried.clear();
        self.stale_values.clear();
        crate::access::end_batch(surface, &self.views);
        crate::navigation::end_batch(surface);
        crate::key_focus::release_hidden_focus(surface);
        crate::system::end_batch(surface);
        crate::selectable_view::end_batch(surface);
        crate::native::end_batch(surface, &self.views);
        crate::view::warm_spares();
    }

    fn get(&self, id: NodeId) -> Option<&NshView> {
        let view = self.views.get(&id);
        if view.is_none() {
            log::debug!("mount: no view {id}");
        }
        view
    }

    pub(crate) fn apply(&mut self, surface: &Rc<Surface>, item: &MountItem) {
        match item {
            MountItem::Create { id, kind } => {
                let view = NshView::new(*id, *kind);
                crate::access::created(surface, &view);
                match kind {
                    ViewKind::Input => crate::text_input::create(surface, &view),
                    ViewKind::Canvas => crate::canvas::create(&view),
                    ViewKind::Image => crate::image::create(&view),
                    ViewKind::WebView
                    | ViewKind::Video
                    | ViewKind::Native
                    | ViewKind::PluginSurface => crate::native::create(surface, &view),
                    _ => {}
                }
                self.views.insert(*id, view);
            }
            MountItem::TrackStates { id, states } => {
                if let Some(view) = self.get(*id) {
                    let was_draw_extra = view.uses_draw_extra();
                    crate::input::track_states(surface, view, *states);
                    if was_draw_extra != view.uses_draw_extra() {
                        view.sync_overflow();
                        view.moved();
                    }
                }
            }
            MountItem::Insert {
                parent,
                child,
                before,
            } => {
                let parent_id = *parent;
                let (Some(parent), Some(child)) = (self.get(parent_id), self.get(*child)) else {
                    return;
                };
                match child.kind() {
                    ViewKind::Modal => return crate::navigation::present(surface, child),
                    ViewKind::HeaderItem => {
                        return crate::navigation::header_item(surface, parent, child);
                    }
                    ViewKind::InputAccessory => {
                        return crate::text_input::accessory(surface, parent, child);
                    }
                    _ => {}
                }
                let before = before
                    .and_then(|b| self.views.get(&b))
                    .filter(|b| b.parent().as_ref() == Some(parent.upcast_ref()));
                let same_parent = child.parent().as_ref() == Some(parent.upcast_ref());
                let already_in_place = same_parent
                    && (before.is_some_and(|b| b == child)
                        || child.next_sibling().as_ref()
                            == before.map(|b| b.upcast_ref::<gtk4::Widget>()));
                if !already_in_place {
                    let parent_draw_extra = parent.uses_draw_extra();
                    if !same_parent && child.parent().is_some() {
                        child.unparent();
                    }
                    // GTK 4's `insert_before` reorders an existing child of
                    // `parent` in place without unparenting or tearing down
                    // its CSS / AT-SPI / mapped state.
                    child.insert_before(parent, before);
                    crate::view::bump_reading_order_epoch();
                    if same_parent {
                        parent.queue_draw();
                    } else {
                        parent.queue_allocate();
                    }
                    if parent_draw_extra != parent.uses_draw_extra() {
                        parent.sync_overflow();
                        parent.moved();
                    }
                }
                crate::transition::inserted(surface, child, self.layout_animation.as_ref());
                if !already_in_place {
                    if parent.kind() == ViewKind::Stack {
                        crate::navigation::stack_changed(surface, parent, Some(child));
                    }
                    let mark_sticky =
                        parent.kind() == ViewKind::Scroll && crate::scroll::has_sticky(parent);
                    crate::selectable_view::touched(surface, child);
                    crate::access::tree_changed(surface);
                    // An attachment's cursor depends on its text's.
                    crate::input::style_changed(child);
                    if mark_sticky {
                        self.dirty_sticky.insert(parent_id);
                    }
                }
            }
            MountItem::Remove { id } => {
                if let Some(view) = self.get(*id) {
                    crate::text_input::removing(surface, view);
                    crate::selectable_view::touched(surface, view);
                    crate::input::removed(surface, view);
                    crate::native::removing_with_views(surface, view, &self.views);
                    crate::keyboard::ime_view_removed(surface, view);
                    // A removal animation detaches the view when it ends.
                    if !crate::transition::removing(surface, view, self.layout_animation.as_ref()) {
                        self.detach(surface, view);
                    }
                    crate::access::tree_changed(surface);
                }
            }
            MountItem::Delete { id } => {
                crate::access::deleted(surface, *id);
                crate::file_drop::deleted(surface, *id);
                crate::navigation::deleted(surface, *id);
                if let Some(view) = self.views.remove(id) {
                    crate::text_input::removing(surface, &view);
                    crate::selectable_view::touched(surface, &view);
                    crate::input::removed(surface, &view);
                    crate::keyboard::ime_view_removed(surface, &view);
                    crate::native::deleted(surface, &view);
                    crate::shader::deleted(surface, &view);
                    crate::gpu::deleted(surface, &view);
                    // A removal animation detaches the view when it ends.
                    if !crate::transition::removing(surface, &view, self.layout_animation.as_ref())
                    {
                        crate::transition::deleted(&view);
                        self.detach(surface, &view);
                    }
                }
            }
            MountItem::FrameContent { id, resize, size } => {
                self.frame_content = Some((*id, *resize, *size));
            }
            MountItem::FrameFrom { id, from, by } => {
                if let Some(view) = self.views.get(from) {
                    let s = view.state();
                    self.carried.carry(*id, *by, s.frame, s.live.as_deref());
                }
            }
            MountItem::Frame { id, frame } => {
                // What `FrameContent` said holds for this frame alone.
                let content = self.frame_content.take_if(|(v, ..)| v == id);
                let carried = self.carried.take(*id);
                let Some(view) = self.get(*id) else { return };
                // A window's size is the window's (it reports it with
                // `set_root_size`).
                if *id == ROOT_ID || crate::window::is_window(surface, *id) {
                    return;
                }
                let mut frame = *frame;
                if view.kind() == ViewKind::Modal {
                    // Where a modal sits is the platform's (a sheet is a
                    // card inside the window): the core only sizes it.
                    let old = view.state().frame;
                    (frame.origin.x.0, frame.origin.y.0) = (old.origin.x.0, old.origin.y.0);
                }
                let start = frame;
                if let Some(carried) = &carried {
                    frame = carried.shown(start);
                }
                let frame = &frame;
                // Compared with where a running layout animation is headed,
                // not with the in-between frame it shows: a frame set back
                // to the shown one must still stop the animation.
                let target = crate::transition::frame_target(view);
                if carried.is_none() && target.unwrap_or(view.state().frame) == *frame {
                    // It goes on with the move it took over, its content
                    // following as the batch says.
                    if let Some((_, resize, size)) = content {
                        crate::transition::follow_content(view, resize, size);
                    }
                    return;
                }
                let old = std::mem::replace(&mut view.state_mut().frame, *frame);
                if old.size.width.0 != frame.size.width.0
                    || old.size.height.0 != frame.size.height.0
                {
                    view.queue_allocate();
                    crate::scroll::resized(surface, view);
                }
                view.moved();
                crate::transition::frame_changed(
                    surface,
                    view,
                    old,
                    self.layout_animation.as_ref(),
                );
                if let Some(carried) = carried {
                    crate::transition::resume_frame(surface, view, carried, start);
                }
                if let Some((_, resize, size)) = content {
                    crate::transition::follow_content(view, resize, size);
                }
                match view.kind() {
                    ViewKind::Stack => crate::navigation::stack_resized(surface, view),
                    ViewKind::Scroll => {
                        crate::shader::resized(view);
                        crate::scroll::resized(surface, view);
                    }
                    ViewKind::Canvas => view.changed(),
                    ViewKind::Image => {
                        crate::shader::resized(view);
                        crate::image::resized(surface, view);
                    }
                    ViewKind::PluginSurface => crate::native::plugin_resized(surface, view),
                    _ => {
                        crate::shader::resized(view);
                        crate::gpu::resized(surface, view);
                    }
                }
            }
            MountItem::ViewStyle { id, style } => {
                let Some(view) = self.get(*id) else { return };
                let allocation_extra = || {
                    if view.uses_draw_extra() {
                        None
                    } else {
                        view.state().live.as_ref().and_then(|live| live.extra())
                    }
                };
                let old_extra = allocation_extra();
                let old = std::mem::replace(&mut view.state_mut().style, style.clone());
                crate::input::style_changed(view);
                crate::transition::style_changed(surface, view, &old);
                crate::access::style_changed(surface, view, &old);
                crate::key_focus::changed(view);
                view.sync_overflow();
                // Only a transform places the view anew (`size_allocate`);
                // any other style (a hover background) only redraws it, so
                // its siblings are not allocated again on every change.
                let placed = old_extra != allocation_extra() || {
                    let s = &view.state().style;
                    s.transform != old.transform || s.transform_origin != old.transform_origin
                };
                if placed {
                    view.moved();
                } else {
                    view.changed();
                }
            }
            MountItem::Text {
                id,
                text,
                layout,
                content,
            } => {
                if let Some(view) = self.get(*id) {
                    let old = view.state().text.as_ref().map(|t| t.text.clone());
                    crate::text::set(view, text, layout, *content);
                    view.sync_overflow();
                    if let Some(old) = old {
                        crate::transition::text_changed(surface, view, &old, text);
                    }
                    crate::selectable_view::touched(surface, view);
                    crate::access::text_changed(view);
                }
            }
            MountItem::Events { id, events } => {
                if let Some(view) = self.get(*id) {
                    let was_draw_extra = view.uses_draw_extra();
                    view.state_mut().events = *events;
                    crate::file_drop::events_changed(surface, view);
                    crate::input::events_changed(surface, view);
                    crate::access::events_changed(surface, view);
                    crate::keyboard::ime_events_changed(surface, view);
                    if was_draw_extra != view.uses_draw_extra() {
                        view.sync_overflow();
                        view.moved();
                    }
                }
            }
            MountItem::Image {
                id,
                source,
                resize_mode,
                options,
            } => {
                if let Some(view) = self.get(*id) {
                    crate::image::set(surface, view, source.as_ref(), *resize_mode, options);
                }
            }
            MountItem::ScrollConfig {
                id,
                horizontal,
                scrollbar_visible,
                replaced,
                mirrored,
                ..
            } => {
                if let Some(view) = self.get(*id) {
                    crate::scroll::config(
                        surface,
                        view,
                        *horizontal,
                        *scrollbar_visible,
                        *replaced,
                        *mirrored,
                    );
                }
            }
            MountItem::ScrollContent { id, size } => {
                if let Some(view) = self.get(*id) {
                    crate::scroll::content(surface, view, *size);
                }
            }
            MountItem::ScrollBy { id, dx, dy } => {
                if let Some(view) = self.get(*id) {
                    crate::scroll::scroll_by(surface, view, dx.0, dy.0);
                }
            }
            MountItem::LayoutDirection { rtl } => self.rtl = *rtl,
            MountItem::Overflow { id, extent } => {
                if let Some(view) = self.get(*id) {
                    let old = std::mem::replace(&mut view.state_mut().overflow, *extent);
                    if old != *extent {
                        view.queue_draw();
                    }
                }
            }
            MountItem::Appearance { appearance } => {
                crate::system::set_appearance(surface, *appearance);
            }
            MountItem::Keymap(keymap) => crate::keymap::set(surface, keymap.clone()),
            MountItem::AccessibilityLabel { id, label } => {
                if let Some(view) = self.get(*id) {
                    crate::access::label(view, label);
                }
            }
            MountItem::StickyCells { id, cells } => {
                let has_sticky = self
                    .get(*id)
                    .is_some_and(|view| crate::scroll::sticky(surface, view, cells.clone()));
                if has_sticky {
                    self.dirty_sticky.insert(*id);
                }
            }
            MountItem::ScrollBehavior { id, behavior } => {
                if let Some(view) = self.get(*id) {
                    crate::scroll::behavior(surface, view, behavior);
                }
            }
            MountItem::Refreshing { id, refreshing } => {
                if let Some(view) = self.get(*id) {
                    crate::scroll::refreshing(surface, view, *refreshing);
                }
            }
            MountItem::Canvas { id, drawing } => {
                if let Some(view) = self.get(*id) {
                    crate::canvas::set(surface, view, drawing.clone());
                }
            }
            MountItem::Shader { id, layer } => {
                if let Some(view) = self.get(*id) {
                    crate::shader::set(surface, view, layer.clone());
                }
            }
            MountItem::GpuView { id, source } => {
                if let Some(view) = self.get(*id) {
                    crate::gpu::set(surface, view, source.clone());
                }
            }
            MountItem::ShaderInput { id } => {
                if let Some(view) = self.get(*id) {
                    crate::shader::input_changed(view);
                }
            }
            MountItem::ShaderTransition {
                id,
                duration,
                reverse,
            } => {
                if let Some(view) = self.get(*id) {
                    crate::shader::start_transition(view, *duration, *reverse);
                }
            }
            MountItem::NavShader { id, shader } => {
                crate::navigation::nav_shader(surface, *id, shader.clone());
            }
            MountItem::Gestures { id, values } => {
                if let Some(view) = self.get(*id) {
                    crate::input::gestures(surface, view, *values);
                }
            }
            MountItem::ViewProps { id, props } => {
                let Some(view) = self.get(*id) else { return };
                let was_draw_extra = view.uses_draw_extra();
                let new_document = view.state().props.selection_document
                    != props.selection_document
                    || view.state().props.selection_margins != props.selection_margins;
                view.set_can_target(!matches!(props.pointer_events, PointerEvents::None));
                view.state_mut().props = props.clone();
                crate::input::props_changed(surface, view);
                crate::selectable_view::props_changed(surface, view);
                if new_document {
                    // No text in the area may have changed.
                    crate::selectable_view::touched(surface, view);
                }
                crate::access::props_changed(surface, view);
                crate::key_focus::changed(view);
                view.sync_overflow();
                if was_draw_extra != view.uses_draw_extra() {
                    view.moved();
                }
            }
            MountItem::LayoutAnimation(a) => self.layout_animation = Some(*a),
            MountItem::Input { id, config } => {
                if let Some(view) = self.get(*id) {
                    crate::text_input::config(surface, view, config);
                }
            }
            MountItem::InputValue { id, text, count } => {
                let stale = self
                    .get(*id)
                    .is_some_and(|view| crate::text_input::value(view, text, *count));
                if stale {
                    self.stale_values.push(*id);
                }
            }
            MountItem::InputContent { id, content } => {
                if let Some(view) = self.get(*id) {
                    crate::text_input::content(view, *content);
                }
            }
            MountItem::ScreenConfig { id, config } => {
                if let Some(view) = self.get(*id) {
                    crate::navigation::screen_config(surface, view, config);
                }
            }
            MountItem::ModalConfig { id, config } => {
                if let Some(view) = self.get(*id) {
                    crate::navigation::modal_config(surface, view, config);
                }
            }
            MountItem::NativeProps { id, props } => {
                if let Some(view) = self.get(*id) {
                    crate::native::props(surface, view, props);
                }
            }
            MountItem::Component { id, name } => {
                if let Some(view) = self.get(*id) {
                    crate::native::component(surface, view, name);
                }
            }
            MountItem::ComponentProps { id, props } => {
                if let Some(view) = self.get(*id)
                    && !crate::gpu::props(surface, view, props)
                {
                    crate::native::component_props(surface, view, props);
                }
            }
            MountItem::Command { id, command } => self.command(surface, *id, command),
            // The animator's (`Surface::apply`).
            MountItem::Animation(_)
            | MountItem::AnimationBindings { .. }
            | MountItem::ComponentPropSlots { .. }
            | MountItem::TreeOrder(_)
            | MountItem::ProjectStates { .. } => {}
        }
    }

    /// Takes `view` out of its parent (a modal is dismissed).
    pub(crate) fn detach(&self, surface: &Rc<Surface>, view: &NshView) {
        crate::text_input::removing(surface, view);
        match view.kind() {
            ViewKind::Modal => return crate::navigation::dismiss(surface, view),
            ViewKind::HeaderItem => return crate::navigation::header_item_removed(surface, view),
            _ => {}
        }
        let parent = view.parent_view();
        let parent_draw_extra = parent.as_ref().is_some_and(NshView::uses_draw_extra);
        if view.parent().is_some() {
            view.unparent();
        }
        if let Some(parent) = parent {
            if parent_draw_extra != parent.uses_draw_extra() {
                parent.sync_overflow();
                parent.moved();
            }
            parent.queue_allocate();
            parent.queue_draw();
            if parent.kind() == ViewKind::Stack {
                crate::navigation::stack_changed(surface, &parent, None);
            }
        }
    }

    fn command(&self, surface: &Rc<Surface>, id: NodeId, command: &Command) {
        let view = self.views.get(&id);
        match command {
            Command::Focus => match view {
                Some(view) if view.kind() == ViewKind::Input => crate::text_input::focus(view),
                Some(view) => crate::key_focus::focus(view),
                None => {}
            },
            Command::FocusInPlace => match view {
                Some(view) if view.kind() == ViewKind::Input => crate::text_input::focus(view),
                Some(view) => crate::scroll::in_place(|| crate::key_focus::focus(view)),
                None => {}
            },
            // A view that is not an input lets go of its own focus only: an
            // input editing elsewhere keeps it. The root (`dismiss_keyboard`)
            // ends any editing.
            Command::Blur => match view {
                Some(view) if view.kind() == ViewKind::Input => crate::text_input::blur(view),
                Some(view) if id != ROOT_ID => crate::key_focus::blur(view),
                _ if id == ROOT_ID => crate::text_input::blur_all(surface),
                _ => {}
            },
            Command::SetSelection { start, end } => {
                if let Some(view) = view
                    && !self.stale_values.contains(&id)
                {
                    crate::text_input::set_selection(view, *start, *end);
                }
            }
            Command::SetSelectionAt(at) => {
                if let Some(view) = view {
                    crate::text_input::place_caret(view, *at);
                }
            }
            Command::ClearSelection => {
                if let Some(view) = view {
                    crate::selectable_view::clear_in(surface, view);
                }
            }
            Command::SelectAll => {
                if let Some(view) = view {
                    crate::selectable_view::select_in(surface, view);
                }
            }
            Command::InsertText(text) => {
                if let Some(view) = view {
                    crate::text_input::insert_text(view, text);
                }
            }
            Command::CommitComposition => {
                if let Some(view) = view {
                    crate::text_input::commit_composition(view);
                }
            }
            Command::ScrollTo { y, .. } if view.is_some_and(|v| v.kind() == ViewKind::Input) => {
                crate::text_input::scroll_to(view.expect("an input"), *y);
            }
            Command::ScrollTo { .. }
            | Command::ScrollToEnd { .. }
            | Command::ScrollToIndex { .. }
            | Command::ZoomTo { .. } => {
                if let Some(view) = view {
                    crate::scroll::command(surface, view, command);
                }
            }
            // A window of the app's own (`Window.open`) hosts dialog root
            // `id`.
            Command::Desktop(desktop) if id != ROOT_ID => {
                crate::window::command(surface, id, view, desktop)
            }
            // Here, with the view at hand: `Surface::view` would borrow the
            // mounter again while a batch is applied.
            Command::AccessibilityFocus => {
                if let Some(view) = view {
                    crate::access::focus(surface, view);
                }
            }
            Command::OpenEditMenu { bounds, actions } => {
                if let Some(view) = view.filter(|v| v.kind() == ViewKind::Input) {
                    crate::input::open_edit_menu(surface, view, *bounds, actions);
                }
            }
            Command::CloseEditMenu => crate::input::close_edit_menu(surface),
            Command::ImageInfo { .. } => crate::image::command(surface, id, command),
            Command::SetJsResponder { .. } | Command::ClearJsResponder => {
                crate::input::command(surface, view, command);
            }
            Command::Reload
            | Command::GoBack
            | Command::GoForward
            | Command::StopLoading
            | Command::InjectJavaScript(_)
            | Command::Evaluate { .. }
            | Command::CancelEvaluate { .. }
            | Command::PostMessage(_)
            | Command::PluginMessage(_)
            | Command::PluginBinary(_)
            | Command::Load(_)
            | Command::WebViewRequest(_)
            | Command::Seek(_)
            | Command::CaptureFrame { .. }
            | Command::Native { .. } => {
                if let Some(view) = view {
                    crate::native::command(surface, view, command);
                }
            }
            other => crate::system::command(surface, id, other),
        }
    }
}
