use std::{
    collections::{HashMap, HashSet},
    mem::{Discriminant, discriminant},
};

use nsh_core::{
    AccessibilityRole, Command, MountBatch, MountItem, NodeId, PointerEvents, Points, ROOT_ID,
    ViewKind,
    detach_batch::{DetachBatch, is_removal},
    id_table::IdTable,
};

use crate::{Appearance, Components, canvas::CanvasView, view::NshView};

// Component IDs keep increasing across replacements. Box each view so
// a sparse page kept by one long-lived node holds only pointers.
pub(crate) type Views = IdTable<Box<NshView>>;

pub(crate) struct Mounter {
    pub(crate) animator: nsh_core::animation::Animator,
    pub(crate) responder: Option<NodeId>,
    pub(crate) views: Views,
    pub(crate) components: Components,
    pub(crate) appearance: Option<Appearance>,
    pub(crate) exit: bool,
    /// The last input was the pointer's (a press): the focus it moved
    /// to a control shows no mark, as CSS's `:focus-visible`; the next
    /// key shows it again.
    pub(crate) pointer_focus: bool,
    /// The app turned the performance line on or off
    /// (`setFpsEnabled`), for the app to apply.
    pub(crate) perf_monitor: Option<bool>,
    pub(crate) keymap: std::sync::Arc<nsh_core::keymap::Keymap>,
    pub(crate) scrolled: Vec<NodeId>,
    pub(crate) dirty_stacks: Vec<NodeId>,
    pub(crate) dirty_screens: Vec<NodeId>,
    /// A root overlay came, went or changed its status line role.
    pub(crate) status_line_dirty: bool,
    pub(crate) modals: Vec<NodeId>,
    pub(crate) pending_modals: Vec<NodeId>,
    pub(crate) back_requests: usize,
    pub(crate) focus_requests: Vec<(NodeId, bool)>,
    pub(crate) dirty_images: Vec<NodeId>,
    pub(crate) removed_images: Vec<NodeId>,
    pub(crate) image_infos: Vec<(u32, String)>,
    /// The views `ref.clearSelection()` was called on.
    pub(crate) clear_selection_requests: Vec<NodeId>,
    /// The views `ref.selectAll()` was called on.
    pub(crate) select_all_requests: Vec<NodeId>,
    /// The system dialogs shown (`AlertDialog`), oldest first.
    pub(crate) dialogs: crate::dialog::Dialogs,
    /// The context menu open (`Menu.popup`), and where the pointer last was.
    pub(crate) menus: crate::menu::Menus,
    /// The scroll bars drawn in the last frame, topmost last.
    pub(crate) scroll_bars: Vec<crate::scrollbar::ScrollBar>,
    /// The Cells text was drawn on this frame (by buffer index), kept to
    /// reuse its allocation (`render.rs`).
    pub(crate) text_cells: Vec<bool>,
    /// The Cells drawn this frame that hold a glyph inside a view with an
    /// `href` (by buffer index), kept to reuse its allocation (`link.rs`).
    pub(crate) links: crate::link::Painted,
    /// The links of the texts drawn last that are stops of Tab
    /// (`TextLink::focus_stop`), by the span's node: no views of their own,
    /// each stands after its text view in the focus order.
    pub(crate) spans: HashMap<NodeId, crate::keyboard::Span>,
    /// The link that has the keyboard focus, which its text shows.
    pub(crate) focused_span: Option<NodeId>,
    unhandled: HashSet<Discriminant<MountItem>>,
    unsupported: HashSet<String>,
}

impl Default for Mounter {
    fn default() -> Self {
        let mut this = Self {
            animator: Default::default(),
            responder: None,
            views: Views::new(),
            components: Components::default(),
            appearance: None,
            exit: false,
            pointer_focus: false,
            perf_monitor: None,
            keymap: Default::default(),
            scrolled: Vec::new(),
            dirty_stacks: Vec::new(),
            dirty_screens: Vec::new(),
            status_line_dirty: false,
            modals: Vec::new(),
            pending_modals: Vec::new(),
            back_requests: 0,
            focus_requests: Vec::new(),
            dirty_images: Vec::new(),
            removed_images: Vec::new(),
            image_infos: Vec::new(),
            clear_selection_requests: Vec::new(),
            select_all_requests: Vec::new(),
            scroll_bars: Vec::new(),
            text_cells: Vec::new(),
            links: Default::default(),
            spans: HashMap::new(),
            focused_span: None,
            dialogs: Default::default(),
            menus: Default::default(),
            unhandled: HashSet::new(),
            unsupported: HashSet::new(),
        };
        this.insert(ROOT_ID, NshView::new(ViewKind::View));
        this
    }
}

impl Mounter {
    fn insert(&mut self, id: NodeId, view: NshView) {
        self.views.insert(id as usize, Box::new(view));
    }

    pub(crate) fn get(&self, id: NodeId) -> Option<&NshView> {
        self.views.get(id as usize).map(Box::as_ref)
    }

    pub(crate) fn get_mut(&mut self, id: NodeId) -> Option<&mut NshView> {
        self.views.get_mut(id as usize).map(Box::as_mut)
    }

    /// Whether `id` is `scope` or inside it.
    pub(crate) fn within(&self, mut id: NodeId, scope: NodeId) -> bool {
        loop {
            if id == scope {
                return true;
            }
            match self.get(id).and_then(|v| v.parent) {
                Some(parent) => id = parent,
                None => return false,
            }
        }
    }

    /// As in the painter, a summary overlay is the terminal's status
    /// line. Only overlays hosted by the surface affect its safe area.
    pub(crate) fn has_status_line(&self) -> bool {
        self.get(ROOT_ID).is_some_and(|root| {
            root.children.iter().any(|&id| {
                self.get(id).is_some_and(|view| {
                    view.props.accessibility.role == AccessibilityRole::Summary
                        && view.props.pointer_events == PointerEvents::BoxNone
                        && view.props.focusable == Some(false)
                        && view.props.overlay_anchor.is_some_and(|a| a.node.is_none())
                })
            })
        })
    }

    fn children_changed(&mut self, parent: NodeId) {
        if parent == ROOT_ID {
            self.status_line_dirty = true;
            return;
        }
        if self
            .get(parent)
            .is_some_and(|view| view.kind == ViewKind::Stack)
            && !self.dirty_stacks.contains(&parent)
        {
            self.dirty_stacks.push(parent);
        }
        if self
            .get(parent)
            .is_some_and(|view| view.kind == ViewKind::Screen)
            && !self.dirty_screens.contains(&parent)
        {
            self.dirty_screens.push(parent);
        }
    }

    fn request_focus(&mut self, id: NodeId, focus: bool) {
        if focus {
            self.focus_requests.retain(|&(_, pending)| !pending);
        } else {
            self.focus_requests.retain(|&(pending, _)| pending != id);
        }
        self.focus_requests.push((id, focus));
    }

    fn cancel_subtree_focus(&mut self, root: NodeId) {
        if self.focus_requests.is_empty() {
            return;
        }
        let mut pending = std::mem::take(&mut self.focus_requests);
        pending.retain(|&(id, focus)| !focus || !crate::keyboard::contains(self, root, id));
        self.focus_requests = pending;
    }

    fn detach(&mut self, id: NodeId) {
        self.cancel_subtree_focus(id);
        if !self.modals.is_empty() {
            self.modals.retain(|&modal| modal != id);
        }
        if !self.pending_modals.is_empty() {
            self.pending_modals.retain(|&modal| modal != id);
        }
        let parent = self.get_mut(id).and_then(|view| {
            if matches!(view.kind, ViewKind::Screen | ViewKind::HeaderItem) {
                view.concealed = true;
            }
            view.parent.take()
        });
        if let Some(parent) = parent {
            if let Some(view) = self.get_mut(parent) {
                view.children.retain(|&child| child != id);
            }
            self.children_changed(parent);
        }
    }

    fn queue_detach(
        &mut self,
        id: NodeId,
        pending_children: &mut DetachBatch<NodeId, (), NodeId>,
        pending_modals: &mut HashSet<NodeId>,
    ) {
        if !self.modals.is_empty() || !self.pending_modals.is_empty() {
            pending_modals.insert(id);
        }
        let parent = self.get_mut(id).and_then(|view| {
            if matches!(view.kind, ViewKind::Screen | ViewKind::HeaderItem) {
                view.concealed = true;
            }
            view.parent.take()
        });
        if let Some(parent) = parent {
            pending_children.push(parent, || (), id);
        }
    }

    fn flush_detaches(
        &mut self,
        pending_children: &mut DetachBatch<NodeId, (), NodeId>,
        pending_modals: &mut HashSet<NodeId>,
    ) {
        if !pending_modals.is_empty() {
            if !self.modals.is_empty() {
                self.modals.retain(|id| !pending_modals.contains(id));
            }
            if !self.pending_modals.is_empty() {
                self.pending_modals
                    .retain(|id| !pending_modals.contains(id));
            }
            pending_modals.clear();
        }
        pending_children.flush(|parent, (), removed| {
            if let Some(view) = self.get_mut(parent) {
                if removed.len() == 1 {
                    let gone = removed[0];
                    view.children.retain(|&id| id != gone);
                } else {
                    let removed: HashSet<NodeId> = removed.into_iter().collect();
                    view.children.retain(|id| !removed.contains(id));
                }
            }
            self.children_changed(parent);
        });
    }

    pub(crate) fn clear(&mut self) {
        self.animator = Default::default();
        self.responder = None;
        self.focus_requests.clear();
        self.clear_selection_requests.clear();
        self.select_all_requests.clear();
        self.scroll_bars.clear();
        self.dialogs.clear();
        self.menus.reset();
        self.spans.clear();
        self.focused_span = None;
        self.views.clear();
        self.insert(ROOT_ID, NshView::new(ViewKind::View));
        self.appearance = None;
        self.exit = false;
        self.keymap = Default::default();
        self.unhandled.clear();
        self.unsupported.clear();
        self.scrolled.clear();
        self.dirty_stacks.clear();
        self.dirty_screens.clear();
        self.status_line_dirty = false;
        self.modals.clear();
        self.pending_modals.clear();
        self.back_requests = 0;
        self.dirty_images.clear();
        self.removed_images.clear();
        self.image_infos.clear();
    }

    pub(crate) fn apply(&mut self, batch: MountBatch) {
        // The scroll views whose viewport or content changed: their offset
        // is pulled back within the content once the batch is applied.
        let mut resized: Vec<NodeId> = Vec::new();
        // The inputs whose value from JS this batch dropped as stale: a
        // selection JS set with it in the batch is stale too (its offsets
        // are for the text JS had, not for what the user typed since).
        let mut stale_values: Vec<NodeId> = Vec::new();
        // Coalesce consecutive `Remove` / `Delete` items per parent so bulk
        // unmounts compact `children` and modal lists in one $O(N)$ pass.
        let mut pending_children: DetachBatch<NodeId, (), NodeId> = DetachBatch::new();
        let mut pending_modals: HashSet<NodeId> = HashSet::new();
        for item in batch.items {
            if !is_removal(&item) {
                self.flush_detaches(&mut pending_children, &mut pending_modals);
            }
            self.animator.apply(&item);
            match item {
                MountItem::Gestures { id, values } => {
                    if let Some(view) = self.get_mut(id) {
                        view.gestures = values;
                    }
                }
                MountItem::Animation(_) | MountItem::LayoutAnimation(_) => {}
                MountItem::AnimationBindings { id, .. } => {
                    if let Some(view) = self.get_mut(id) {
                        view.animated = Default::default();
                        if let Some(canvas) = &mut view.canvas {
                            canvas.args.clear();
                        }
                    }
                }
                MountItem::Create { id, kind } => {
                    if !matches!(
                        kind,
                        ViewKind::View
                            | ViewKind::Text
                            | ViewKind::Image
                            | ViewKind::Canvas
                            | ViewKind::Native
                            | ViewKind::Input
                            | ViewKind::Scroll
                            | ViewKind::Stack
                            | ViewKind::Screen
                            | ViewKind::HeaderItem
                            | ViewKind::Modal
                            | ViewKind::InputAccessory
                    ) && self.unsupported.insert(format!("{kind:?}"))
                    {
                        log::warn!(
                            "terminal: {kind:?} is not supported in the terminal and is left out"
                        );
                    }
                    self.insert(id, NshView::new(kind));
                }
                MountItem::Insert {
                    parent,
                    child,
                    before,
                } => {
                    // There is no software keyboard to show it over, as on the desktops.
                    if self
                        .get(child)
                        .is_some_and(|view| view.kind == ViewKind::InputAccessory)
                    {
                        continue;
                    }
                    let was_attached = self.get(child).is_some_and(|v| v.parent.is_some());
                    let modal_position = self.modals.iter().position(|&id| id == child);
                    self.detach(child);
                    if self.get(parent).is_none() || self.get(child).is_none() {
                        continue;
                    }
                    self.get_mut(child).unwrap().parent = Some(parent);
                    let siblings = &mut self.get_mut(parent).unwrap().children;
                    let index = before
                        .and_then(|b| siblings.iter().position(|&id| id == b))
                        .unwrap_or(siblings.len());
                    siblings.insert(index, child);
                    self.children_changed(parent);
                    if self.get(child).is_some_and(|v| v.image.is_some())
                        && !self.dirty_images.contains(&child)
                    {
                        self.dirty_images.push(child);
                    }
                    if let Some(view) = self.get_mut(child)
                        && let Some(modal) = &mut view.modal
                    {
                        if !was_attached {
                            modal.closed = false;
                            modal.shown = false;
                            modal.reported = Default::default();
                        }
                        view.concealed = modal.closed;
                        if let Some(index) = modal_position {
                            self.modals.insert(index.min(self.modals.len()), child);
                        } else {
                            self.pending_modals.push(child);
                        }
                    }
                }
                MountItem::Remove { id } => {
                    if self.get(id).is_some_and(|v| v.image.is_some()) {
                        self.removed_images.push(id);
                    }
                    self.queue_detach(id, &mut pending_children, &mut pending_modals);
                }
                MountItem::Delete { id } => {
                    if self.get(id).is_some_and(|v| v.image.is_some()) {
                        self.removed_images.push(id);
                    }
                    self.queue_detach(id, &mut pending_children, &mut pending_modals);
                    pending_children.discard_parent(&id);
                    self.views.remove(id as usize);
                }
                MountItem::Frame { id, frame } => {
                    let mut dirty_image = false;
                    if let Some(view) = self.get_mut(id) {
                        if view.scroll.is_some()
                            && view.frame.size != frame.size
                            && !resized.contains(&id)
                        {
                            resized.push(id);
                        }
                        dirty_image = view.image.is_some() && view.frame.size != frame.size;
                        view.frame = frame;
                    }
                    if dirty_image && !self.dirty_images.contains(&id) {
                        self.dirty_images.push(id);
                    }
                }
                MountItem::ViewStyle { id, style } => {
                    if let Some(view) = self.get_mut(id) {
                        view.style = *style;
                        if view.states & nsh_core::tailwind::state::HOVERED == 0 {
                            view.rest_fill = if crate::render::clips_background(view) {
                                nsh_core::Color::TRANSPARENT
                            } else {
                                view.style.background_color
                            };
                        }
                    }
                }
                MountItem::ViewProps { id, props } => {
                    if let Some(view) = self.get_mut(id) {
                        let line = view.parent == Some(ROOT_ID)
                            && (view.props.accessibility.role == AccessibilityRole::Summary
                                || props.accessibility.role == AccessibilityRole::Summary);
                        view.props = *props;
                        self.status_line_dirty |= line;
                    }
                }
                MountItem::Keymap(keymap) => self.keymap = keymap,
                MountItem::Command {
                    id,
                    command: Command::SetJsResponder { block },
                } => {
                    self.responder = block.then_some(id);
                }
                MountItem::Command {
                    command: Command::ClearJsResponder,
                    ..
                } => self.responder = None,
                MountItem::Input { id, config } => {
                    if let Some(view) = self.get_mut(id) {
                        let auto_focus = config.auto_focus && view.input.is_none();
                        view.input = Some(config);
                        if auto_focus {
                            self.request_focus(id, true);
                        }
                    }
                }
                MountItem::InputValue { id, text, count } => {
                    if let Some(field) = self.get_mut(id).and_then(|v| v.field.as_mut())
                        && field.set_value(&text, count)
                    {
                        stale_values.push(id);
                    }
                }
                MountItem::InputContent { id, content } => {
                    if let Some(field) = self.get_mut(id).and_then(|v| v.field.as_mut()) {
                        field.content = content;
                    }
                }
                MountItem::Command {
                    id,
                    command: Command::SetSelection { start, end },
                } => {
                    if !stale_values.contains(&id)
                        && let Some(field) = self.get_mut(id).and_then(|v| v.field.as_mut())
                    {
                        field.select(start, end);
                    }
                }
                MountItem::Command {
                    id,
                    command: Command::Focus | Command::FocusInPlace,
                } => self.request_focus(id, true),
                MountItem::Command {
                    id,
                    command: Command::Blur,
                } => self.request_focus(id, false),
                MountItem::Command {
                    id,
                    command: Command::ClearSelection,
                } => self.clear_selection_requests.push(id),
                MountItem::Command {
                    id,
                    command: Command::SelectAll,
                } => self.select_all_requests.push(id),
                MountItem::TrackStates { id, states } => {
                    if let Some(view) = self.get_mut(id) {
                        view.tracked = states;
                        // The focus is reported whatever the view tracks.
                        view.states &= nsh_core::input::reported_states(states);
                    }
                }
                MountItem::ProjectStates { id, states } => {
                    if let Some(view) = self.get_mut(id) {
                        view.projected = states;
                    }
                }
                MountItem::Events { id, events } => {
                    let mut dirty_image = false;
                    if let Some(view) = self.get_mut(id) {
                        dirty_image = view.image.is_some() && view.events != events;
                        view.events = events;
                    }
                    if dirty_image && !self.dirty_images.contains(&id) {
                        self.dirty_images.push(id);
                    }
                }
                MountItem::Text {
                    id,
                    layout,
                    content,
                    text,
                } => {
                    if let Some(view) = self.get_mut(id) {
                        view.text_content = Some(text);
                        view.text = Some((layout, content));
                    }
                }
                MountItem::Canvas { id, drawing } => {
                    if let Some(view) = self.get_mut(id) {
                        match &mut view.canvas {
                            Some(canvas) => canvas.drawing = drawing,
                            None => view.canvas = Some(Box::new(CanvasView::new(drawing))),
                        }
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
                    if let Some(scroll) = self.get_mut(id).and_then(|view| view.scroll.as_mut()) {
                        scroll.horizontal = horizontal;
                        // A bar of the app's own (a themed `Scrollbar`) is
                        // drawn as the terminal's: `nsh/base`'s Scrollbar
                        // shows nothing in the terminal idiom.
                        scroll.indicator = scrollbar_visible || replaced;
                        scroll.mirrored = mirrored;
                    }
                }
                MountItem::Image {
                    id,
                    source,
                    resize_mode,
                    options,
                } => {
                    if let Some(view) = self.get_mut(id) {
                        view.image = Some(crate::image::ImageMount {
                            source,
                            resize_mode,
                            options,
                        });
                        if !self.dirty_images.contains(&id) {
                            self.dirty_images.push(id);
                        }
                    }
                }
                MountItem::Command {
                    command: Command::ImageInfo { id, uri },
                    ..
                } => self.image_infos.push((id, uri)),
                MountItem::ScrollContent { id, size } => {
                    if let Some(scroll) = self.get_mut(id).and_then(|view| view.scroll.as_mut()) {
                        scroll.content = size;
                        if !resized.contains(&id) {
                            resized.push(id);
                        }
                    }
                }
                MountItem::ScrollBehavior { id, behavior } => {
                    if let Some(scroll) = self.get_mut(id).and_then(|view| view.scroll.as_mut()) {
                        scroll.behavior = *behavior;
                    }
                }
                // Pinned at every frame (`render.rs`): a cell no longer in
                // the set is drawn at its frame again.
                MountItem::StickyCells { id, cells } => {
                    if let Some(scroll) = self.get_mut(id).and_then(|view| view.scroll.as_mut()) {
                        scroll.sticky = cells;
                    }
                }
                MountItem::ScrollBy { id, dx, dy } => {
                    if let Some(scroll) = self.get_mut(id).and_then(|view| view.scroll.as_mut()) {
                        // Core anchoring moves with content changes; it must not be clamped.
                        if scroll.horizontal {
                            scroll.x += dx;
                        } else {
                            scroll.y += dy;
                        }
                        scroll.applied = scroll.applied.wrapping_add(1);
                        if !self.scrolled.contains(&id) {
                            self.scrolled.push(id);
                        }
                    }
                }
                MountItem::Command {
                    id,
                    command: Command::ScrollTo { x, y, .. },
                } if self.get(id).is_some_and(|view| view.scroll.is_some()) => {
                    if let Some(view) = self.get_mut(id)
                        && let Some(scroll) = &mut view.scroll
                    {
                        let max = scroll.max(view.frame.size);
                        if scroll.horizontal {
                            scroll.x = (x + scroll.behavior.content_inset.left)
                                .max(Points::ZERO)
                                .min(max.x);
                        } else {
                            scroll.y = (y + scroll.behavior.content_inset.top)
                                .max(Points::ZERO)
                                .min(max.y);
                        }
                        scroll.applied = scroll.applied.wrapping_add(1);
                        if !self.scrolled.contains(&id) {
                            self.scrolled.push(id);
                        }
                    }
                }
                MountItem::ModalConfig { id, config } => {
                    if let Some(modal) = self.get_mut(id).and_then(|v| v.modal.as_mut()) {
                        modal.config = config;
                    }
                }
                MountItem::Command {
                    command: Command::Back,
                    ..
                } => self.back_requests += 1,
                MountItem::ScreenConfig { id, config } => {
                    if let Some(screen) = self.get_mut(id).and_then(|view| view.screen.as_mut()) {
                        screen.config = *config;
                        if !self.dirty_screens.contains(&id) {
                            self.dirty_screens.push(id);
                        }
                    }
                }
                MountItem::Appearance { appearance } => self.appearance = Some(appearance),
                MountItem::Component { id, name } => {
                    let component = self.components.make(&name);
                    if component.is_none() && self.unsupported.insert(name.to_string()) {
                        log::warn!(
                            "terminal: native component {name} is not supported in the terminal and is left out"
                        );
                    }
                    if let Some(view) = self.get_mut(id) {
                        view.component = component;
                        view.component_name = Some(name.to_string());
                    }
                }
                MountItem::ComponentProps { id, props } => {
                    if let Some(component) = self.get_mut(id).and_then(|v| v.component.as_mut()) {
                        component.set_props(&props);
                    }
                }
                MountItem::Command {
                    command: Command::ExitApp,
                    ..
                } => self.exit = true,
                MountItem::Command {
                    command: Command::PerfMonitor(enabled),
                    ..
                } => self.perf_monitor = Some(enabled),
                // `Application.quit()`: the app ends, as with a menu's quit role.
                MountItem::Command {
                    command: Command::Desktop(ref desktop),
                    ..
                } if **desktop == nsh_core::desktop::DesktopCommand::Quit => self.exit = true,
                // The app's design tokens, for the platform's own controls
                // (Linux's menus, iOS's and Android's alerts). The
                // terminal's own controls (menus, the menu bar, system
                // dialogs, the focus) are drawn in the terminal theme's
                // colors, as its other programs are, and the app's views
                // already have the tokens resolved in the core: there is
                // nothing left for them to change here.
                MountItem::Command {
                    command: Command::Tokens(_) | Command::MediaSession(_),
                    ..
                } => {}
                MountItem::Command {
                    command: Command::Dialog(dialog),
                    ..
                } => self.dialogs.show(*dialog),
                MountItem::Command {
                    command: Command::CloseDialog(dialog),
                    ..
                } => self.dialogs.close(dialog),
                MountItem::Command {
                    command: Command::Desktop(ref desktop),
                    ..
                } if matches!(
                    **desktop,
                    nsh_core::desktop::DesktopCommand::PopupMenu { .. }
                        | nsh_core::desktop::DesktopCommand::ClosePopupMenu
                        | nsh_core::desktop::DesktopCommand::SetMenu(_)
                        | nsh_core::desktop::DesktopCommand::SetMenuBar(_)
                ) =>
                {
                    match &**desktop {
                        nsh_core::desktop::DesktopCommand::PopupMenu { items, at } => {
                            self.menus.popup(items, *at);
                        }
                        nsh_core::desktop::DesktopCommand::ClosePopupMenu => {
                            self.menus.close_popup();
                        }
                        nsh_core::desktop::DesktopCommand::SetMenu(items) => {
                            self.menus.set_application_menu(items.as_deref());
                        }
                        nsh_core::desktop::DesktopCommand::SetMenuBar(mode) => {
                            self.menus.set_menu_bar(*mode);
                        }
                        _ => {}
                    }
                }
                MountItem::Command { id, ref command }
                    if self
                        .get_mut(id)
                        .and_then(|v| v.component.as_mut())
                        .is_some_and(|c| c.command(command)) => {}
                MountItem::AccessibilityLabel { id, label } => {
                    if let Some(view) = self.get_mut(id) {
                        view.props.accessibility.label = label;
                    }
                }
                // Text, layout and accessibility already have their core representation.
                MountItem::TreeOrder(nodes) => {
                    for (order, id) in nodes.into_iter().enumerate() {
                        if let Some(view) = self.get_mut(id) {
                            view.tree_order = order;
                        }
                    }
                }
                // Nothing moves on its way in a terminal.
                MountItem::Overflow { .. }
                | MountItem::LayoutDirection { .. }
                | MountItem::FrameFrom { .. } => {}
                other => {
                    if self.unhandled.insert(discriminant(&other)) {
                        log::warn!("terminal: mount operation not implemented: {other:?}");
                    }
                }
            }
        }
        self.flush_detaches(&mut pending_children, &mut pending_modals);
        for id in resized {
            self.pull_back(id);
        }
        crate::navigation::end_batch(self);
    }

    /// Scroll view `id` past the end of its content (the viewport grew, a
    /// terminal made taller, or the content shrank) is pulled back to it,
    /// as the GUI platforms' scroll views clamp their offset: no blank rows
    /// below the content's end. After the whole batch, so the `ScrollBy`
    /// that keeps the visible content in place is applied first.
    fn pull_back(&mut self, id: NodeId) {
        let Some(view) = self.get_mut(id) else {
            return;
        };
        let size = view.frame.size;
        let Some(scroll) = view.scroll.as_mut() else {
            return;
        };
        let max = scroll.max(size);
        let moved = if scroll.horizontal {
            (scroll.x > max.x).then(|| scroll.x = max.x)
        } else {
            (scroll.y > max.y).then(|| scroll.y = max.y)
        };
        if moved.is_some() && !self.scrolled.contains(&id) {
            self.scrolled.push(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_views_only_retains_live_nodes() {
        let mut tree = Mounter::default();
        let mut batch = MountBatch::default();
        // Churn across several pages while the root stays alive.
        let last = 4 * nsh_core::id_table::PAGE as NodeId + 3;
        for id in (3..last).step_by(2) {
            batch.items.push(MountItem::Create {
                id,
                kind: ViewKind::View,
            });
            batch.items.push(MountItem::Delete { id });
        }
        batch.items.push(MountItem::Create {
            id: last,
            kind: ViewKind::View,
        });
        let attach = || MountItem::Insert {
            parent: ROOT_ID,
            child: last,
            before: None,
        };
        batch.items.push(attach());
        batch.items.push(MountItem::Remove { id: last });
        tree.apply(batch);

        assert!(tree.get(last - 2).is_none());
        assert_eq!(tree.get(last).unwrap().parent, None);
        assert_eq!(tree.views.len(), 2);

        // A detached view can be mounted again with the same ID.
        let mut batch = MountBatch::default();
        batch.items.push(attach());
        tree.apply(batch);
        assert_eq!(tree.get(ROOT_ID).unwrap().children, [last]);
        assert_eq!(tree.get(last).unwrap().parent, Some(ROOT_ID));
    }

    #[test]
    fn bulk_remove_and_delete_preserve_remaining_children_order() {
        let mut tree = Mounter::default();
        let mut mount = MountBatch::default();
        let start = ROOT_ID + 1;
        let end = start + 200;
        for id in start..end {
            mount.items.push(MountItem::Create {
                id,
                kind: ViewKind::View,
            });
            mount.items.push(MountItem::Insert {
                parent: ROOT_ID,
                child: id,
                before: None,
            });
        }
        tree.apply(mount);

        let mut unmount = MountBatch::default();
        for id in start..end {
            if id.is_multiple_of(2) {
                unmount.items.push(MountItem::Remove { id });
                unmount.items.push(MountItem::Delete { id });
            }
        }
        tree.apply(unmount);

        let expected: Vec<NodeId> = (start..end).filter(|id| !id.is_multiple_of(2)).collect();
        assert_eq!(tree.get(ROOT_ID).unwrap().children, expected);
        assert!(tree.get(start).is_none() || !start.is_multiple_of(2));
        assert_eq!(tree.get(expected[0]).unwrap().parent, Some(ROOT_ID));
    }

    #[test]
    #[ignore = "micro-benchmark; run with --ignored --nocapture"]
    fn bench_tui_bulk_detach() {
        let n = 5_000u32;
        let start = ROOT_ID + 1;
        let end = start + n;
        let setup = || {
            let mut tree = Mounter::default();
            let mut mount = MountBatch::default();
            for id in start..end {
                mount.items.push(MountItem::Create {
                    id,
                    kind: ViewKind::View,
                });
                mount.items.push(MountItem::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                });
            }
            tree.apply(mount);
            tree
        };

        // BEFORE: per-child detach()
        let mut tree1 = setup();
        let t0 = std::time::Instant::now();
        for id in start..end {
            tree1.detach(id);
            tree1.views.remove(id as usize);
        }
        let before = t0.elapsed();
        assert!(tree1.get(ROOT_ID).unwrap().children.is_empty());

        // AFTER: batched MountBatch Remove + Delete
        let mut tree2 = setup();
        let mut unmount = MountBatch::default();
        for id in start..end {
            unmount.items.push(MountItem::Remove { id });
            unmount.items.push(MountItem::Delete { id });
        }
        let t1 = std::time::Instant::now();
        tree2.apply(unmount);
        let after = t1.elapsed();
        assert!(tree2.get(ROOT_ID).unwrap().children.is_empty());

        println!(
            "TUI bulk unmount (N={n}): before={before:?}, after={after:?}, speedup={:.1}x",
            before.as_secs_f64() / after.as_secs_f64()
        );
    }
}
