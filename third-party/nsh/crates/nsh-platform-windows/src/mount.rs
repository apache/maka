//! Applies mount items to the views, in order. Each kind of content has
//! its module ([`crate::text`], [`crate::image`], [`crate::scroll`],
//! [`crate::text_input`], [`crate::navigation`], ...); this file only
//! keeps the view table and the tree.

use std::{cell::RefCell, rc::Rc};

use nsh_core::{
    Command, EventKind, EventPayload, LayoutAnimation, MountItem, NodeId, ROOT_ID, Transform,
    TransformKind, ViewKind, ViewStyle,
    desktop::DesktopCommand,
    detach_batch::{DetachAction, DetachBatch},
};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{surface::Surface, view::NshView};

/// Every live view of a surface by node id (the root included).
///
/// Shared by the mounter and the surface: looking a view up never needs
/// the mounter, which a batch holds while it is applied, so modules may
/// find views from any callback (an image that was already cached
/// answers while the item that asked for it is applied).
#[derive(Default)]
pub(crate) struct Views(RefCell<FxHashMap<NodeId, NshView>>);

impl Views {
    /// The view of node `id`.
    pub(crate) fn get(&self, id: NodeId) -> Option<NshView> {
        self.0.borrow().get(&id).cloned()
    }

    /// The view of node `id`, `None` outer while the tree is borrowed.
    pub(crate) fn try_get(&self, id: NodeId) -> Option<Option<NshView>> {
        self.0
            .try_borrow()
            .ok()
            .map(|views| views.get(&id).cloned())
    }

    /// The live shader views (including the root for a screen effect) at
    /// device readiness. None if an outer callback still borrows the tree;
    /// the caller installs nothing until the whole snapshot can be taken.
    pub(crate) fn try_shader_views(&self) -> Option<Vec<NshView>> {
        let mut shaders = Vec::new();
        for view in self.0.try_borrow().ok()?.values() {
            if view.try_state_mut()?.shader.is_some() {
                shaders.push(view.clone());
            }
        }
        Some(shaders)
    }

    fn insert(&self, id: NodeId, view: NshView) {
        self.0.borrow_mut().insert(id, view);
    }

    pub(crate) fn remove(&self, id: NodeId) -> Option<NshView> {
        self.0.borrow_mut().remove(&id)
    }

    fn take(&self) -> FxHashMap<NodeId, NshView> {
        std::mem::take(&mut *self.0.borrow_mut())
    }
}

/// The views of a surface.
pub(crate) struct Mounter {
    /// Every live view by node id (the root included).
    pub(crate) views: Rc<Views>,
    /// The root view.
    pub(crate) root: NshView,
    /// Rejected OS-window roots stay detached instead of becoming terminal dialogs.
    terminal_windows: FxHashSet<NodeId>,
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
    /// Children queued for bulk removal from the same parent during consecutive
    /// `Remove` / `Delete` items, flushed in one $O(N)$ pass per parent.
    pending_unparents: DetachBatch<usize, NshView, NshView>,
    /// Whether [`Self::apply`] is currently inside a batch ending with
    /// [`Self::end_batch`]; standalone calls detach immediately.
    in_batch: bool,
    /// Whether the current batch mutated text content, tree topology, or
    /// selectable-view geometry.
    selection_dirty: bool,
    /// Whether the current batch moved, sized, transformed, clipped or
    /// inserted views: the built-in bars are pinned again once it is
    /// applied ([`crate::scroll::pin_bars`]).
    bars_moved: bool,
    /// Whether this batch changed hit-testable geometry, visibility, tree
    /// structure, or hover tracking and should schedule a coalesced hover and
    /// cursor repick at [`Self::end_batch`].
    content_changed: bool,
    /// The views that lost the keyboard focus as this batch took them out of
    /// the tree, and whether it put them in a parent again
    /// ([`Self::report_moved_blurs`]).
    unfocused: Vec<(NshView, bool)>,
}

/// Items known never to alter text content, tree topology, or view geometry.
/// Everything else — including any future `MountItem` variant — marks the
/// active area selection dirty so cached hit-test geometry cannot go stale.
/// `ViewStyle`, `ViewProps`, and `Frame` are checked inline in `Mounter::apply`
/// so opacity/color/a11y-only updates preserve the drag cache.
fn item_keeps_selection_geometry(item: &MountItem) -> bool {
    matches!(
        item,
        MountItem::TrackStates { .. }
            | MountItem::ProjectStates { .. }
            | MountItem::Events { .. }
            | MountItem::Image { .. }
            | MountItem::Refreshing { .. }
            | MountItem::Canvas { .. }
            | MountItem::Shader { .. }
            | MountItem::GpuView { .. }
            | MountItem::ShaderTransition { .. }
            | MountItem::NavShader { .. }
            | MountItem::ShaderInput { .. }
            | MountItem::Appearance { .. }
            | MountItem::Keymap(_)
            | MountItem::AccessibilityLabel { .. }
            | MountItem::LayoutAnimation(_)
            | MountItem::Animation(_)
            | MountItem::AnimationBindings { .. }
            | MountItem::Gestures { .. }
            | MountItem::InputValue { .. }
            | MountItem::ComponentPropSlots { .. }
            | MountItem::ComponentProps { .. }
            | MountItem::ViewStyle { .. }
            | MountItem::ViewProps { .. }
            | MountItem::Frame { .. }
    )
}

/// Commands that can change hit-test geometry in place without already
/// scheduling a repick through scroll or layout updates.
fn command_moves_content(command: &Command) -> bool {
    matches!(
        command,
        Command::Dialog(_) | Command::CloseDialog(_) | Command::Back
    )
}

impl Mounter {
    pub(crate) fn new(root: NshView) -> Self {
        let views = Rc::new(Views::default());
        views.insert(ROOT_ID, root.clone());
        Mounter {
            views,
            root,
            terminal_windows: FxHashSet::default(),
            layout_animation: None,
            frame_content: None,
            carried: Default::default(),
            rtl: false,
            stale_values: Vec::new(),
            dirty_sticky: FxHashSet::default(),
            pending_unparents: DetachBatch::new(),
            in_batch: false,
            selection_dirty: false,
            bars_moved: false,
            content_changed: false,
            unfocused: Vec::new(),
        }
    }

    /// Starts a mount batch so consecutive removals coalesce until the next
    /// non-removal item or [`Self::end_batch`].
    pub(crate) fn begin_batch(&mut self) {
        self.in_batch = true;
        self.selection_dirty = false;
    }

    fn mark_selection_dirty(&mut self, surface: &Surface) {
        if self.in_batch {
            self.selection_dirty = true;
        } else {
            crate::selectable_view::invalidate_cache(surface.key());
        }
    }

    pub(crate) fn flush_unparents(&mut self) {
        self.pending_unparents
            .flush(|_, parent, children| parent.unparent_children(&children));
    }

    /// Removes every view but the root.
    pub(crate) fn clear(&mut self) {
        self.in_batch = false;
        self.selection_dirty = false;
        self.flush_unparents();
        let root_children = self.root.child_views();
        self.root.unparent_children(&root_children);
        let root = self.root.clone();
        for (_, view) in self.views.take() {
            if view != root {
                view.clear_detached_links();
            }
        }
        // A screen effect's or transition's layer is the root's: it goes
        // with the views that mounted it.
        root.state_mut().shader = None;
        if root.has_motion_cache() {
            crate::render::drop_view_motion_cache(&root);
        }
        self.views.insert(ROOT_ID, root);
        self.terminal_windows.clear();
        self.layout_animation = None;
        self.frame_content = None;
        self.carried.clear();
        self.dirty_sticky.clear();
        self.bars_moved = false;
        self.content_changed = false;
        self.unfocused.clear();
    }

    /// The focused views the batch moved, taken out of the tree and put back
    /// in it, hear their blur. The core blurs a view left out of any window
    /// itself (one still in it only as its removal animates too), and a
    /// deleted one hears none.
    fn report_moved_blurs(&mut self, surface: &Surface) {
        let views = &self.views;
        let moved = self.unfocused.extract_if(.., |(view, moved)| {
            *moved && view.attached() && !crate::transition::animating_out(view)
        });
        for (view, _) in moved {
            if views.get(view.id()).as_ref() == Some(&view) {
                surface.event(view.id(), EventKind::Blur, EventPayload::None);
            }
        }
    }

    /// The batch is applied.
    pub(crate) fn end_batch(&mut self, surface: &Rc<Surface>) {
        self.in_batch = false;
        let content_changed = std::mem::replace(&mut self.content_changed, false);
        self.flush_unparents();
        self.report_moved_blurs(surface);
        self.unfocused.clear();
        if !self.dirty_sticky.is_empty() {
            for id in self.dirty_sticky.drain() {
                if let Some(view) = self.views.get(id) {
                    crate::scroll::front_sticky(&view);
                }
            }
        }
        if std::mem::take(&mut self.bars_moved) {
            // Every frame of the batch is in place now: a bar pinned while a
            // clipping ancestor already had its new frame and its own view
            // still had its old one is pinned again.
            let roots = std::iter::once(self.root.clone()).chain(
                crate::app_window::ids(surface)
                    .into_iter()
                    .filter_map(|id| self.views.get(id)),
            );
            crate::scroll::pin_bars(surface, roots);
        }
        self.layout_animation = None;
        self.frame_content = None;
        crate::text_input::end_batch(surface);
        self.carried.clear();
        self.stale_values.clear();
        let selection_dirty = std::mem::replace(&mut self.selection_dirty, false);
        crate::selectable_view::end_batch(surface, selection_dirty);
        crate::navigation::end_batch(surface);
        crate::system::end_batch(surface);
        crate::native::end_batch(surface);
        crate::popup::sync(surface);
        if content_changed {
            crate::input::content_moved(surface, None);
        }
    }

    fn get(&self, id: NodeId) -> Option<NshView> {
        let view = self.views.get(id);
        if view.is_none() {
            log::debug!("mount: no view {id}");
        }
        view
    }

    pub(crate) fn apply(&mut self, surface: &Rc<Surface>, item: &MountItem) {
        self.pending_unparents
            .flush_before(item, |_, parent, children| {
                parent.unparent_children(&children)
            });
        if !item_keeps_selection_geometry(item) {
            self.mark_selection_dirty(surface);
        }
        match item {
            MountItem::Create { id, kind } => {
                let view = NshView::new(*id, *kind);
                crate::access::created(&view);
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
                if let Some(view) = &self.get(*id) {
                    crate::input::track_states(surface, view, *states);
                    self.content_changed = true;
                }
            }
            MountItem::Insert { child, .. } if self.terminal_windows.contains(child) => {}
            MountItem::Insert {
                parent,
                child,
                before,
            } => {
                let parent_id = *parent;
                let (Some(parent), Some(child)) = (&self.get(parent_id), &self.get(*child)) else {
                    return;
                };
                // Its scroll views are in sight where their new ancestors
                // leave them.
                if child.scroll_count() > 0 {
                    self.bars_moved = true;
                }
                self.content_changed = true;
                for (view, moved) in &mut self.unfocused {
                    *moved |= crate::input::holds(child, view);
                }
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
                    .and_then(|id| self.views.get(id))
                    .filter(|before| before.parent_view().as_ref() == Some(parent));
                child.insert_before(parent, before.as_ref());
                crate::transition::inserted(surface, child, self.layout_animation.as_ref());
                if parent.kind() == ViewKind::Stack {
                    crate::navigation::stack_changed(surface, parent, Some(child));
                }
                if parent.kind() == ViewKind::Scroll && crate::scroll::has_sticky(parent) {
                    self.dirty_sticky.insert(parent_id);
                }
            }
            MountItem::Remove { id } => {
                if let Some(view) = self.get(*id) {
                    self.content_changed = true;
                    if let Some(focused) = crate::input::removed(surface, &view) {
                        self.unfocused.push((focused, false));
                    }
                    crate::navigation::removing(surface, &view);
                    crate::native::removing(surface, &view);
                    // A removal animation detaches the view when it ends.
                    if !crate::transition::removing(surface, &view, self.layout_animation.as_ref())
                    {
                        self.detach_batched(surface, &view);
                    }
                }
            }
            MountItem::Delete { id } => {
                self.terminal_windows.remove(id);
                crate::file_drop::deleted(surface, *id);
                if let Some(view) = self.views.remove(*id) {
                    self.content_changed = true;
                    if let Some(focused) = crate::input::removed(surface, &view) {
                        self.unfocused.push((focused, false));
                    }
                    crate::navigation::removing(surface, &view);
                    crate::access::deleted(&view);
                    crate::native::deleted(surface, &view);
                    crate::shader::deleted(surface, &view);
                    crate::gpu_view::deleted(surface, &view);
                    crate::navigation::deleted(surface, &view);
                    // A removal animation detaches the view when it ends.
                    if !crate::transition::removing(surface, &view, self.layout_animation.as_ref())
                    {
                        crate::transition::deleted(&view);
                        self.detach_batched(surface, &view);
                    }
                }
            }
            MountItem::FrameContent { id, resize, size } => {
                self.frame_content = Some((*id, *resize, *size));
            }
            MountItem::FrameFrom { id, from, by } => {
                if let Some(view) = self.views.get(*from) {
                    let s = view.state();
                    self.carried.carry(*id, *by, s.frame, s.live.as_deref());
                }
            }
            MountItem::Frame { id, frame } => {
                // What `FrameContent` said holds for this frame alone.
                let content = self.frame_content.take_if(|(v, ..)| v == id);
                let carried = self.carried.take(*id);
                let Some(view) = &self.get(*id) else { return };
                // A window's root takes its window's size, which the core
                // lays it out at (`set_root_size`).
                if *id == ROOT_ID || crate::app_window::is_window(surface, *id) {
                    return;
                }
                let mut frame = *frame;
                if view.kind() == ViewKind::Modal {
                    // Where a modal sits is navigation's (over the whole
                    // window): the core only sizes it.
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
                self.mark_selection_dirty(surface);
                self.bars_moved = true;
                let old = std::mem::replace(&mut view.state_mut().frame, *frame);
                let same_size = old.size == frame.size;
                if same_size {
                    view.moved_translation_only();
                } else {
                    view.moved();
                    crate::scroll::resized(surface, view);
                }
                crate::transition::frame_changed(
                    surface,
                    view,
                    old,
                    self.layout_animation.as_ref(),
                );
                if let Some(carried) = carried {
                    crate::transition::resume_frame(surface, view, carried, start);
                }
                if view.state().frame != old {
                    self.content_changed = true;
                }
                if let Some((_, resize, size)) = content {
                    crate::transition::follow_content(view, resize, size);
                }
                match view.kind() {
                    ViewKind::Stack => crate::navigation::stack_resized(surface, view),
                    ViewKind::Scroll => crate::scroll::resized(surface, view),
                    ViewKind::Canvas if !same_size => view.changed(),
                    ViewKind::WebView
                    | ViewKind::Video
                    | ViewKind::Native
                    | ViewKind::PluginSurface => crate::native::resized(view),
                    ViewKind::Image => {
                        crate::shader::resized(view);
                        crate::image::resized(surface, view);
                    }
                    _ => {
                        crate::shader::resized(view);
                        crate::gpu_view::resized(surface, view);
                    }
                }
            }
            MountItem::ViewStyle { id, style } => {
                let Some(view) = &self.get(*id) else { return };
                if !view.state().style.hidden && style.hidden {
                    // Blur and commit any active IME composition before flipping
                    // `hidden`, so synchronous WM_IME_COMPOSITION commits instead
                    // of hitting `!can_hold_focus` -> `drop_quietly()`.
                    crate::text_input::removing(surface, view);
                }
                let old = std::mem::replace(&mut view.state_mut().style, style.clone());
                if old.hidden != style.hidden
                    || old.transform != style.transform
                    || old.transform_origin != style.transform_origin
                {
                    self.mark_selection_dirty(surface);
                }
                if old.transform != style.transform
                    || old.transform_origin != style.transform_origin
                    || old.overflow_hidden != style.overflow_hidden
                {
                    self.bars_moved = true;
                }
                crate::input::style_changed(view);
                if old.cursor != style.cursor {
                    crate::input::cursor_changed(surface);
                }
                crate::transition::style_changed(surface, view, &old);
                crate::access::style_changed(view, &old);
                if old.background_color != style.background_color {
                    crate::native::style_changed(surface, view);
                }
                {
                    let s = view.state();
                    if old.hidden != s.style.hidden
                        || old.overflow_hidden != s.style.overflow_hidden
                        || old.transform != s.style.transform
                        || old.transform_origin != s.style.transform_origin
                        || old.clip_path() != s.style.clip_path()
                    {
                        self.content_changed = true;
                    }
                }
                let pure_translation_only = only_pure_translation_style_changed(&old, style)
                    && only_pure_translation_style_changed(&old, &view.state().style);
                if pure_translation_only {
                    view.moved_translation_only();
                } else {
                    view.moved();
                }
            }
            MountItem::Text {
                id,
                text,
                layout,
                content,
            } => {
                if let Some(view) = &self.get(*id) {
                    let old = view.state().text.as_ref().map(|t| t.text.clone());
                    crate::text::set(view, text, layout, *content);
                    crate::input::text_changed(surface, view);
                    if let Some(old) = old {
                        crate::transition::text_changed(surface, view, &old, text);
                    }
                    crate::access::text_changed(view);
                    self.content_changed = true;
                }
            }
            MountItem::Events { id, events } => {
                if let Some(view) = &self.get(*id) {
                    let was = view.state().events.contains(nsh_core::EventKind::TextInput);
                    view.state_mut().events = *events;
                    crate::input::events_changed(surface, view);
                    crate::file_drop::events_changed(surface, view);
                    crate::access::events_changed(view);
                    crate::native::events_changed(surface, view);
                    if was != events.contains(nsh_core::EventKind::TextInput) {
                        crate::text_input::update_ime(surface);
                    }
                    self.content_changed = true;
                }
            }
            MountItem::Image {
                id,
                source,
                resize_mode,
                options,
            } => {
                if let Some(view) = &self.get(*id) {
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
                if let Some(view) = &self.get(*id) {
                    crate::scroll::config(
                        surface,
                        view,
                        *horizontal,
                        *scrollbar_visible,
                        *replaced,
                        *mirrored,
                    );
                    self.content_changed = true;
                }
            }
            MountItem::ScrollContent { id, size } => {
                if let Some(view) = &self.get(*id) {
                    crate::scroll::content(surface, view, *size);
                    self.content_changed = true;
                }
            }
            MountItem::ScrollBy { id, dx, dy } => {
                if let Some(view) = &self.get(*id) {
                    crate::scroll::scroll_by(surface, view, dx.0, dy.0);
                    self.content_changed = true;
                }
            }
            MountItem::LayoutDirection { rtl } => {
                self.rtl = *rtl;
                self.content_changed = true;
            }
            MountItem::Overflow { id, extent } => {
                if let Some(view) = &self.get(*id) {
                    view.state_mut().overflow = *extent;
                    self.content_changed = true;
                }
            }
            MountItem::Appearance { appearance } => {
                crate::system::set_appearance(surface, *appearance);
            }
            MountItem::Keymap(keymap) => crate::keymap::set(surface, keymap.clone()),
            MountItem::AccessibilityLabel { id, label } => {
                if let Some(view) = &self.get(*id) {
                    crate::access::label(view, label);
                }
            }
            MountItem::StickyCells { id, cells } => {
                if let Some(view) = &self.get(*id) {
                    if crate::scroll::sticky(surface, view, cells.clone()) {
                        self.dirty_sticky.insert(*id);
                    }
                    self.content_changed = true;
                }
            }
            MountItem::ScrollBehavior { id, behavior } => {
                if let Some(view) = &self.get(*id) {
                    crate::scroll::behavior(surface, view, behavior);
                }
            }
            MountItem::Refreshing { id, refreshing } => {
                if let Some(view) = &self.get(*id) {
                    crate::scroll::refreshing(surface, view, *refreshing);
                }
            }
            MountItem::Canvas { id, drawing } => {
                if let Some(view) = &self.get(*id) {
                    crate::canvas::set(surface, view, drawing.clone());
                }
            }
            MountItem::GpuView { id, source } => {
                if let Some(view) = &self.get(*id) {
                    crate::gpu_view::set(surface, view, source.clone());
                }
            }
            MountItem::Shader { id, layer } => {
                if let Some(view) = &self.get(*id) {
                    crate::shader::set(surface, view, layer.clone());
                }
            }
            // A shader's pictures are taken as the window draws.
            MountItem::ShaderInput { .. } => {}
            MountItem::ShaderTransition {
                id,
                duration,
                reverse,
            } => {
                if let Some(view) = &self.get(*id) {
                    crate::shader::start_transition(surface, view, *duration, *reverse);
                }
            }
            MountItem::NavShader { id, shader } => {
                crate::navigation::nav_shader(surface, *id, shader.clone());
            }
            MountItem::Gestures { id, values } => {
                if let Some(view) = &self.get(*id) {
                    crate::input::gestures(surface, view, *values);
                }
            }
            MountItem::ViewProps { id, props } => {
                let Some(view) = &self.get(*id) else { return };
                let mut old = std::mem::replace(&mut view.state_mut().props, props.clone());
                if old.selection_margins != props.selection_margins {
                    self.mark_selection_dirty(surface);
                    old.selection_margins = props.selection_margins;
                    if old == *props {
                        return;
                    }
                }
                if old.selectable_view != props.selectable_view
                    || old.continues_text != props.continues_text
                    || old.selection_document != props.selection_document
                {
                    self.mark_selection_dirty(surface);
                }
                crate::input::props_changed(surface, view);
                crate::text_input::props_changed(surface, view, &old, props);
                crate::access::props_changed(view);

                // Moving a Select highlight changes the trigger's active descendant.
                // The popup paints the row. Only other changes can affect the trigger.
                if old.accessibility.active_descendant != props.accessibility.active_descendant {
                    old.accessibility.active_descendant = props.accessibility.active_descendant;
                    if old == *props {
                        return;
                    }
                }
                self.content_changed = true;
            }
            MountItem::LayoutAnimation(a) => self.layout_animation = Some(*a),
            MountItem::Input { id, config } => {
                if let Some(view) = &self.get(*id) {
                    crate::text_input::config(surface, view, config);
                }
            }
            MountItem::InputValue { id, text, count } => {
                if let Some(view) = &self.get(*id)
                    && crate::text_input::value(view, text, *count)
                {
                    self.stale_values.push(*id);
                }
            }
            MountItem::InputContent { id, content } => {
                if let Some(view) = &self.get(*id) {
                    crate::text_input::content(view, *content);
                }
            }
            MountItem::ScreenConfig { id, config } => {
                if let Some(view) = &self.get(*id) {
                    crate::navigation::screen_config(surface, view, config);
                    self.content_changed = true;
                }
            }
            MountItem::ModalConfig { id, .. } if self.terminal_windows.contains(id) => {}
            MountItem::ModalConfig { id, config } => {
                if let Some(view) = &self.get(*id) {
                    crate::navigation::modal_config(surface, view, config);
                    self.content_changed = true;
                }
            }
            MountItem::NativeProps { id, props } => {
                if let Some(view) = &self.get(*id) {
                    crate::native::props(surface, view, props);
                    self.content_changed = true;
                }
            }
            MountItem::Component { id, name } => {
                if let Some(view) = &self.get(*id) {
                    crate::native::component(surface, view, name);
                    self.content_changed = true;
                }
            }
            MountItem::ComponentProps { id, props } => {
                if let Some(view) = &self.get(*id)
                    && !crate::gpu_view::props(surface, view, props)
                {
                    crate::native::component_props(surface, view, props);
                }
            }
            // Pixel terminals use desktop layout, not OS shell integration.
            MountItem::Command {
                id,
                command: Command::Desktop(command),
            } if surface.terminal_active.get().is_some() => {
                if *id == ROOT_ID {
                    match command.as_ref() {
                        DesktopCommand::SetMenuLabels(labels) => {
                            surface.chrome.labels.replace((**labels).clone());
                        }
                        DesktopCommand::SetQuitOnRequest(quit) => {
                            crate::quit_request::set_listening(surface, *quit);
                        }
                        DesktopCommand::Quit => surface.terminal_quit.set(true),
                        _ => {}
                    }
                }
                if *id != ROOT_ID && matches!(command.as_ref(), DesktopCommand::OpenWindow(_)) {
                    self.terminal_windows.insert(*id);
                    if let Some(view) = self.get(*id) {
                        crate::navigation::release(surface, &view);
                    }
                }
            }
            MountItem::Command { id, command } => {
                // Before the focus it may give one of them again.
                self.report_moved_blurs(surface);
                self.command(surface, *id, command);
                if command_moves_content(command) {
                    self.content_changed = true;
                }
            }
            // The animator's (`Surface::apply`).
            MountItem::Animation(_)
            | MountItem::AnimationBindings { .. }
            | MountItem::ComponentPropSlots { .. }
            | MountItem::ProjectStates { .. } => {}
            MountItem::TreeOrder(nodes) => {
                for (order, id) in nodes.iter().enumerate() {
                    if let Some(view) = self.get(*id) {
                        view.state_mut().tree_order = order;
                    }
                }
            }
        }
        // What the item may change on screen is drawn again, whether or not
        // what applied it said so: a partial frame draws only that.
        match redrawn(item) {
            Redraw::Nothing => {}
            Redraw::View(id) => {
                if let Some(view) = self.views.get(id) {
                    view.changed();
                }
            }
            Redraw::Window => surface.invalidate(),
        }
    }

    /// Queues `view` for batched unparenting from its parent during consecutive
    /// `Remove` / `Delete` items, flushing immediately for modals, headers, and
    /// navigation stacks whose handlers inspect sibling order right away.
    fn detach_batched(&mut self, surface: &Rc<Surface>, view: &NshView) {
        if view.kind() == ViewKind::Modal {
            // Before the focus its dismissal gives back.
            self.report_moved_blurs(surface);
        }
        if !self.in_batch {
            self.detach(surface, view);
            return;
        }
        if matches!(
            self.pending_unparents.schedule_detach(
                view.ptr_id(),
                view.kind(),
                || view.parent_view().map(|p| (p.ptr_id(), p.kind(), p)),
                view.clone(),
                |_, parent, children| parent.unparent_children(&children),
            ),
            DetachAction::Immediate
        ) {
            self.detach(surface, view);
        } else {
            crate::keyboard::forget(surface, view);
        }
    }

    /// Takes `view` out of its parent (a modal is dismissed).
    pub(crate) fn detach(&self, surface: &Rc<Surface>, view: &NshView) {
        match view.kind() {
            ViewKind::Modal => return crate::navigation::dismiss(surface, view),
            ViewKind::HeaderItem => return crate::navigation::header_item_removed(surface, view),
            _ => {}
        }
        // A view that leaves has no keyboard focus to keep (its listeners
        // hear no more keys).
        crate::keyboard::forget(surface, view);
        let parent = view.parent_view();
        view.unparent();
        if let Some(parent) = parent
            && parent.kind() == ViewKind::Stack
        {
            crate::navigation::stack_changed(surface, &parent, None);
        }
    }

    fn command(&self, surface: &Rc<Surface>, id: NodeId, command: &Command) {
        let view = self.views.get(id);
        let view = view.as_ref();
        match command {
            // A field edits; a focusable custom view takes the keyboard
            // focus as Tab gives it.
            Command::Focus => match view {
                Some(view) if view.kind() == ViewKind::Input => crate::text_input::focus(view),
                Some(view) if view.id() != ROOT_ID => {
                    crate::keyboard::focus_control(surface, view);
                }
                _ => {}
            },
            Command::FocusInPlace => match view {
                Some(view) if view.kind() == ViewKind::Input => {
                    crate::text_input::focus_in_place(view)
                }
                Some(view) if view.id() != ROOT_ID => {
                    crate::keyboard::focus_pointer(surface, view);
                }
                _ => {}
            },
            // A view that is not an input lets go of its own focus only: a
            // field editing elsewhere keeps it. The root (`dismiss_keyboard`)
            // ends any editing.
            Command::Blur => match view {
                Some(view) if view.kind() == ViewKind::Input => crate::text_input::blur(view),
                Some(view) if id != ROOT_ID => crate::keyboard::blur(surface, view),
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
                    crate::selectable_view::clear_in(view);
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
            // Here, with the view at hand: `Surface::view` would borrow the
            // mounter again while a batch is applied.
            Command::AccessibilityFocus => {
                if let Some(view) = view {
                    crate::access::focus(surface, view, crate::access::FocusedBy::App);
                }
            }
            Command::OpenEditMenu { bounds, actions } => {
                if let Some(view) = view.filter(|v| v.kind() == ViewKind::Input) {
                    crate::text_input::open_edit_menu(surface, view, *bounds, actions);
                }
            }
            Command::CloseEditMenu => crate::chrome::close_edit_menu(surface),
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
            | Command::SendInput(_)
            | Command::PostMessage(_)
            | Command::Load(_)
            | Command::PluginMessage(_)
            | Command::PluginBinary(_)
            | Command::WebViewRequest(_)
            | Command::Seek(_)
            | Command::CaptureFrame { .. }
            | Command::Native { .. } => {
                if let Some(view) = view {
                    crate::native::command(surface, view, command);
                }
            }
            // A window of the app's own (`Window.open`) shows dialog root
            // `id`.
            Command::Desktop(desktop) if id != ROOT_ID => {
                crate::app_window::command(surface, id, view, desktop);
            }
            // A dialog shows over the window whose content raised it. The
            // app raises an alert without naming one (`AlertDialog.show`):
            // it is the focused window's, else the first's.
            Command::Dialog(dialog) => {
                let window = match view {
                    Some(v) if id != ROOT_ID => crate::app_window::window_of(surface, v),
                    _ => crate::app_window::dialog_window(surface),
                };
                crate::system::show_dialog(surface, window, dialog);
            }
            other => crate::system::command(surface, id, other),
        }
    }
}

/// True when `t` evaluates to a pure 2D translation (no scale, rotation,
/// skew, perspective, or unresolved size fractions).
fn is_pure_2d_translation(t: &Transform) -> bool {
    t.ops().iter().all(|op| {
        matches!(
            op.kind,
            TransformKind::TranslateX | TransformKind::TranslateY
        ) || op.value == op.kind.identity()
    })
}

/// True when `a` and `b` differ at most in `transform` (both pure 2D
/// translations) and `transition` metadata.
fn only_pure_translation_style_changed(a: &ViewStyle, b: &ViewStyle) -> bool {
    if !is_pure_2d_translation(&a.transform) || !is_pure_2d_translation(&b.transform) {
        return false;
    }
    let mut normalized = b.clone();
    normalized.transform = a.transform;
    normalized.transition = a.transition;
    normalized
        .additional_transitions
        .clone_from(&a.additional_transitions);
    *a == normalized
}

/// What a mount item may change on screen.
enum Redraw {
    Nothing,
    /// The view and its subtree.
    View(NodeId),
    /// Anything.
    Window,
}

/// What `item` may change on screen once applied. Insertions and removals
/// draw their parents again themselves ([`NshView::insert_before`],
/// [`NshView::unparent`]), and so does a shader's layer, only when it
/// changes what is drawn before its next frame ([`crate::shader::set`]); a
/// new view is drawn when it is inserted.
fn redrawn(item: &MountItem) -> Redraw {
    match item {
        MountItem::Create { .. }
        | MountItem::Insert { .. }
        | MountItem::Remove { .. }
        | MountItem::Delete { .. }
        | MountItem::TrackStates { .. }
        | MountItem::Events { .. }
        | MountItem::AccessibilityLabel { .. }
        | MountItem::Gestures { .. }
        | MountItem::Keymap(_)
        | MountItem::LayoutAnimation(_)
        | MountItem::Animation(_)
        | MountItem::AnimationBindings { .. }
        | MountItem::ComponentPropSlots { .. }
        | MountItem::TreeOrder(_)
        | MountItem::ProjectStates { .. }
        | MountItem::Shader { .. }
        | MountItem::GpuView { .. }
        | MountItem::NavShader { .. }
        // `Frame` and `ViewStyle` call `moved()` or `moved_translation_only()`
        // themselves so pure 2D translations keep `content_changes` intact;
        // `FrameContent` and `FrameFrom` only hold for the `Frame` that
        // follows them.
        | MountItem::FrameContent { .. }
        | MountItem::FrameFrom { .. }
        | MountItem::Frame { .. }
        | MountItem::ViewStyle { .. } => Redraw::Nothing,
        MountItem::Text { id, .. }
        | MountItem::Image { id, .. }
        | MountItem::ScrollConfig { id, .. }
        | MountItem::ScrollContent { id, .. }
        | MountItem::ScrollBy { id, .. }
        | MountItem::Overflow { id, .. }
        | MountItem::StickyCells { id, .. }
        | MountItem::ScrollBehavior { id, .. }
        | MountItem::Refreshing { id, .. }
        | MountItem::Canvas { id, .. }
        | MountItem::ShaderInput { id }
        | MountItem::ShaderTransition { id, .. }
        | MountItem::ViewProps { id, .. }
        | MountItem::Input { id, .. }
        | MountItem::InputValue { id, .. }
        | MountItem::InputContent { id, .. }
        | MountItem::ScreenConfig { id, .. }
        | MountItem::ModalConfig { id, .. }
        | MountItem::NativeProps { id, .. }
        | MountItem::Component { id, .. }
        | MountItem::ComponentProps { id, .. }
        | MountItem::Command { id, .. } => Redraw::View(*id),
        MountItem::LayoutDirection { .. } | MountItem::Appearance { .. } => Redraw::Window,
    }
}
