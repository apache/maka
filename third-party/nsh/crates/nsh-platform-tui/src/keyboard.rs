//! Keyboard focus uses the same projected geometry as drawing and pointer input.

use nsh_core::{
    EventKind, EventPayload, NodeId, PayloadValue, Point, ROOT_ID, ViewKind,
    input::{has_press, next_states},
    keymap::{KeyMatch, Keystroke},
    tailwind::state::{FOCUS_WITHIN, FOCUSED},
};
use nsh_engine::EngineControl;
use ratatui_core::layout::Position;

use crate::{
    Handled,
    key_scheme::{Action, typed_text},
    mount::Mounter,
    render::Geometry,
};

/// A link of a text that is a stop of Tab (`TextLink::focus_stop`): no
/// view of its own, it stands after its text `view` in the focus order,
/// `index` among the text's links in text order, and takes Return as a
/// click on its characters does.
#[derive(Clone, Debug)]
pub(crate) struct Span {
    pub(crate) view: NodeId,
    pub(crate) index: usize,
    pub(crate) events: nsh_core::EventMask,
    pub(crate) range: std::ops::Range<u32>,
}

/// The view `id` is, or the text view of link `id`.
pub(crate) fn host(tree: &Mounter, id: NodeId) -> NodeId {
    tree.spans.get(&id).map_or(id, |span| span.view)
}

/// The view around `id`: its parent, or a link's text view.
fn parent(tree: &Mounter, id: NodeId) -> Option<NodeId> {
    match tree.get(id) {
        Some(view) => view.parent,
        None => tree.spans.get(&id).map(|span| span.view),
    }
}

/// Where stop `id` comes in the focus order: its view's place in the tree,
/// a link right after its text, in text order.
fn order(tree: &Mounter, id: NodeId) -> (usize, usize) {
    match tree.spans.get(&id) {
        Some(span) => (
            tree.get(span.view).map_or(usize::MAX, |v| v.tree_order),
            span.index + 1,
        ),
        None => (tree.get(id).map_or(usize::MAX, |v| v.tree_order), 0),
    }
}

#[derive(Default)]
pub(crate) struct Keyboard {
    pub(crate) focused: Option<NodeId>,
    /// Reused when projecting focus-within onto mounted views.
    focus_path: Vec<NodeId>,
    /// The text of the last search match outside any control; traversal continues from it.
    pub(crate) search_point: Option<NodeId>,
    /// The control the focus last left for none (Escape out of a field):
    /// the next Tab continues after it, not from the top.
    left: Option<NodeId>,
    modals: Vec<ModalFocus>,
    /// The layers the focus went into (a root view's children: the page,
    /// a sheet's panel, any overlay), each with the stop it came from: a
    /// layer that goes with the focus in it gives it back there, as a
    /// modal does.
    layers: Vec<LayerFocus>,
    screens: Vec<NodeId>,
    screen_focus: Vec<(NodeId, Option<NodeId>)>,
    pending_scroll_focus: Option<ScrollFocus>,
    /// Focus changes made here, and those the app's keymap has caught up
    /// with: the app's bindings that hold only while a control is focused
    /// (an editor's Tab) change in effects on its focus, so until the
    /// engine has run them the mirrored keymap is the old focus's.
    moved: u64,
    caught_up: u64,
    /// The inbox the engine tells through that it caught up with a focus
    /// change: after the batches that change made, so the keymap they
    /// carry is applied first.
    pub(crate) sync: Option<(
        crossbeam_channel::Sender<crate::surface::Message>,
        std::sync::Arc<crate::surface::Wake>,
    )>,
}

#[derive(Clone, Copy)]
struct ModalFocus {
    id: NodeId,
    parent: NodeId,
    restore: Option<NodeId>,
    initial: bool,
}

#[derive(Clone, Copy)]
struct LayerFocus {
    layer: NodeId,
    restore: NodeId,
}

/// The layer `id` is in: the child of its root view (the surface, or the
/// modal it is in) around it. An overlay's view is one of these, shown in
/// its root view whatever its place in the app.
fn layer(tree: &Mounter, id: NodeId) -> Option<NodeId> {
    let mut id = host(tree, id);
    loop {
        let parent = tree.get(id)?.parent?;
        if parent == ROOT_ID || tree.get(parent)?.kind == ViewKind::Modal {
            return Some(id);
        }
        id = parent;
    }
}

/// The covering layer (`covering_layer`) over `id`'s layer in its root
/// view, if any: the root view's child above `id`'s that takes it out of
/// reach.
pub(crate) fn covering_root(tree: &Mounter, geometry: &[Geometry], id: NodeId) -> Option<NodeId> {
    let own = layer(tree, id)?;
    let scope = tree.get(own)?.parent?;
    let cover = covering_layer(tree, geometry, scope)?;
    let own_order = tree.get(own)?.tree_order;
    (cover > own_order)
        .then(|| {
            tree.get(scope)?
                .children
                .iter()
                .copied()
                .find(|&child| tree.get(child).is_some_and(|v| v.tree_order == cover))
        })
        .flatten()
}

/// The tree order of the topmost layer of `scope`'s root view that covers
/// the page under it and takes presses (a sheet's or a dialog's backdrop),
/// if any: the stops of the layers below it are out of reach.
fn covering_layer(tree: &Mounter, geometry: &[Geometry], scope: NodeId) -> Option<usize> {
    let root = tree.get(scope)?;
    let bounds = |id: NodeId| {
        geometry
            .iter()
            .find(|g| g.id == id && !g.visible.is_empty())
            .map(|g| g.bounds)
    };
    let page = root.children.first().and_then(|&id| bounds(id))?;
    root.children.iter().skip(1).rev().find_map(|&id| {
        let view = tree.get(id)?;
        let covers = bounds(id)?;
        (has_press(view.events)
            && view.props.pointer_events != nsh_core::PointerEvents::None
            && !view.style.hidden
            && covers.left <= page.left
            && covers.top <= page.top
            && covers.right >= page.right
            && covers.bottom >= page.bottom)
            .then_some(view.tree_order)
    })
}

#[derive(Clone, Copy)]
enum FocusPosition {
    Nearest,
    RetainVisible,
}

#[derive(Clone, Copy)]
struct ScrollFocus {
    scroll: NodeId,
    anchor: Point<i32>,
    position: FocusPosition,
}

/// The terminal cursor of an editor's sink: an editable input without a caret
/// of its own and without columns (1 pt wide), which an `Editor` or a
/// `RichEditor` keeps at its caret. The cursor is the Cell at its origin, while
/// the nearest ancestor with Cells shows it.
pub(crate) fn sink_cursor(tree: &Mounter, geometry: &[Geometry], id: NodeId) -> Option<Position> {
    let find = |id: NodeId| geometry.iter().find(|g| g.id == id);
    let g = find(id)?;
    if g.bounds.right > g.bounds.left {
        return None;
    }
    let (x, y) = (
        u16::try_from(g.bounds.left).ok()?,
        u16::try_from(g.bounds.top).ok()?,
    );
    let at = Position::new(x, y);
    let mut parent = tree.get(id)?.parent;
    while let Some(id) = parent {
        if let Some(g) = find(id)
            && !g.visible.is_empty()
        {
            return g.visible.contains(at).then_some(at);
        }
        parent = tree.get(id)?.parent;
    }
    None
}

/// The view is inside an overlay anchored to another view (a menu's, a
/// select's or a popover's popup).
fn in_anchored_overlay(tree: &Mounter, id: NodeId) -> bool {
    anchored_overlay(tree, id).is_some()
}

/// The overlay anchored to another view that `id` is inside, if any.
fn anchored_overlay(tree: &Mounter, id: NodeId) -> Option<NodeId> {
    let mut id = host(tree, id);
    loop {
        let view = tree.get(id)?;
        if view.props.overlay_anchor.is_some() {
            return Some(id);
        }
        id = view.parent?;
    }
}

/// Whether anchored overlay `popup` hangs from a trigger: its anchor is a
/// focus stop among `candidates`, or holds one.
fn triggered(tree: &Mounter, popup: NodeId, candidates: &[&Geometry]) -> bool {
    let Some(anchor) = tree
        .get(popup)
        .and_then(|view| view.props.overlay_anchor.as_ref())
        .and_then(|anchor| anchor.node)
    else {
        return false;
    };
    candidates
        .iter()
        .any(|g| contains(tree, anchor, g.id) || contains(tree, g.id, anchor))
}

pub(crate) fn contains(tree: &Mounter, ancestor: NodeId, mut id: NodeId) -> bool {
    loop {
        if id == ancestor {
            return true;
        }
        let Some(parent) = parent(tree, id) else {
            return false;
        };
        id = parent;
    }
}

impl Keyboard {
    pub(crate) fn candidates<'a>(
        &self,
        tree: &Mounter,
        geometry: &'a [Geometry],
    ) -> Vec<&'a Geometry> {
        self.candidates_in(tree, geometry, crate::navigation::focus_scope(tree))
    }

    fn candidates_in<'a>(
        &self,
        tree: &Mounter,
        geometry: &'a [Geometry],
        scope: NodeId,
    ) -> Vec<&'a Geometry> {
        let mut candidates: Vec<_> = geometry
            .iter()
            .filter(|g| {
                // A text's link: while its text is a part of the scope.
                if let Some(span) = tree.spans.get(&g.id) {
                    return input_scope(tree, span.view) == scope
                        && g.bounds.right > g.bounds.left
                        && g.bounds.bottom > g.bounds.top;
                }
                input_scope(tree, g.id) == scope
                    && tree.get(g.id).is_some_and(|view| {
                        let editable = view.input.as_ref().is_some_and(|config| config.editable);
                        let subcell_input = editable
                            || (view.input.is_some() && view.props.focusable == Some(true));
                        // A field narrower than a Cell (an editor's sink
                        // at its caret, 1 pt wide) is laid out without
                        // columns, yet takes focus and keyboard navigation
                        // as on the other platforms (including when
                        // read-only and explicitly focusable); a control
                        // without Cells is not there.
                        !view.props.accessibility.state.disabled
                            && view.props.focus_stop(has_press(view.events) || editable)
                            && (subcell_input
                                || (g.bounds.right > g.bounds.left
                                    && g.bounds.bottom > g.bounds.top))
                    })
            })
            .collect();
        candidates.sort_by_key(|g| order(tree, g.id));
        // A backdrop over the page (a sheet's, a dialog's) takes what is
        // under it out of reach: Tab stays in the layers above it, as in
        // a modal, and enters them first.
        if let Some(cover) = covering_layer(tree, geometry, scope) {
            let above = |id: NodeId| {
                layer(tree, id)
                    .and_then(|l| tree.get(l))
                    .is_some_and(|l| l.tree_order > cover)
            };
            candidates.retain(|g| above(g.id));
        }
        candidates
    }

    pub(crate) fn focus(
        &mut self,
        id: Option<NodeId>,
        tree: &mut Mounter,
        control: &EngineControl,
    ) {
        self.focus_field(id, tree, control, true);
    }

    /// Focuses `id`; a field that takes the focus selects its whole text
    /// (`selectTextOnFocus`) unless `select` is false: a Shift-press keeps
    /// the selection it extends.
    pub(crate) fn focus_field(
        &mut self,
        id: Option<NodeId>,
        tree: &mut Mounter,
        control: &EngineControl,
        select: bool,
    ) {
        let old = self.focused;
        let left = self.left;
        let old_span = tree.focused_span.filter(|&span| Some(span) == old);
        self.focused = id;
        self.search_point = None;
        self.left = if id.is_none() {
            old.or(self.left)
        } else {
            None
        };
        if old != id {
            if let Some(field) = old
                .and_then(|id| tree.get_mut(id))
                .and_then(|v| v.field.as_mut())
            {
                field.focused = false;
            }
            if let Some(view) = id.and_then(|id| tree.get_mut(id))
                && let Some(field) = view.field.as_mut()
            {
                field.focused = true;
                if select
                    && view
                        .input
                        .as_ref()
                        .is_some_and(|config| config.select_text_on_focus)
                {
                    field.select_all();
                }
                field.report(id.unwrap(), control, false);
            }
        }
        tree.focused_span = id.filter(|id| tree.spans.contains_key(id));
        // Into a layer from none (the stop a backdrop just covered, or
        // the field Escape left): it gives the focus back to that stop.
        if let (Some(old), Some(new)) = (old.or(left), id)
            && let (Some(from), Some(into)) = (layer(tree, old), layer(tree, new))
            && from != into
        {
            self.layers.retain(|entry| entry.layer != into);
            self.layers.push(LayerFocus {
                layer: into,
                restore: old,
            });
        }
        if let Some(focused) = id {
            let mut parent = Some(host(tree, focused));
            while let Some(id) = parent {
                let Some(view) = tree.get(id) else {
                    break;
                };
                if view.kind == ViewKind::Modal {
                    break;
                }
                if view.kind == ViewKind::Screen {
                    if let Some((_, saved)) = self
                        .screen_focus
                        .iter_mut()
                        .find(|(screen, _)| *screen == id)
                    {
                        *saved = Some(focused);
                    } else {
                        self.screen_focus.push((id, Some(focused)));
                    }
                }
                parent = view.parent;
            }
        }
        // The core derives ancestor focus-within from focused transitions.
        // Clear the old focus first, even when the new node has a lower id.
        if old != id
            && let Some(view) = old.and_then(|id| tree.get_mut(id))
            && view.states & FOCUSED != 0
        {
            view.states &= !FOCUSED;
            control.set_states(old.unwrap(), view.states);
        }
        // A link has no view to hold its states: it is focused or not.
        if old != id {
            if let Some(old) = old_span {
                control.set_states(old, 0);
            }
            if let Some(id) = id.filter(|id| tree.spans.contains_key(id)) {
                control.set_states(id, FOCUSED);
            }
        }
        self.sync_states(tree, control);
        if old != id {
            if let Some(old) = old {
                control.dispatch_event(old, EventKind::Blur, EventPayload::None);
            }
            if let Some(id) = id {
                control.dispatch_event(id, EventKind::Focus, EventPayload::None);
            }
            self.moved += 1;
            if let Some((sender, wake)) = self.sync.clone() {
                let moved = self.moved;
                control.flush(move |_| {
                    if sender.send(crate::surface::Message::Focused(moved)).is_ok() {
                        wake.notify();
                    }
                });
            } else {
                self.caught_up = self.moved;
            }
        }
    }

    /// The engine has run what focus change `moved` made, and its batches are applied.
    pub(crate) fn is_caught_up(&self) -> bool {
        self.caught_up >= self.moved
    }

    pub(crate) fn caught_up(&mut self, moved: u64) {
        self.caught_up = self.caught_up.max(moved);
    }

    /// The stop a pointer's press on `node` gives the focus to: `node`
    /// or its nearest ancestor that Tab stops at, as terminal apps move
    /// the focus to what is clicked (`None`: the press is on no stop).
    pub(crate) fn pressed_stop(
        &self,
        node: NodeId,
        tree: &Mounter,
        geometry: &[Geometry],
    ) -> Option<NodeId> {
        let candidates = self.candidates(tree, geometry);
        let mut ancestor = Some(node);
        while let Some(id) = ancestor {
            if candidates.iter().any(|g| g.id == id) {
                return Some(id);
            }
            ancestor = tree.get(id).and_then(|view| view.parent);
        }
        None
    }

    /// Focuses the control around a search match, or none, keeping the match's text as the search point.
    pub(crate) fn focus_match(
        &mut self,
        text: NodeId,
        tree: &mut Mounter,
        geometry: &[Geometry],
        control: &EngineControl,
    ) {
        self.pending_scroll_focus = None;
        let candidates = self.candidates(tree, geometry);
        let mut ancestor = Some(text);
        while let Some(id) = ancestor
            && !candidates.iter().any(|g| g.id == id)
        {
            ancestor = tree.get(id).and_then(|view| view.parent);
        }
        self.focus(ancestor, tree, control);
        if ancestor.is_none() {
            self.search_point = Some(text);
            self.left = None;
        }
    }

    fn sync_states(&mut self, tree: &mut Mounter, control: &EngineControl) {
        // Walk the focused node's ancestors once, including the view
        // that hosts a focused text link, before mutating the views.
        self.focus_path.clear();
        self.focus_path
            .extend(std::iter::successors(self.focused, |&id| parent(tree, id)));
        for (index, view) in tree.views.iter_mut() {
            let id = index as NodeId;
            // FOCUSED is reported whatever the view tracks (`next_states`):
            // the painter draws every focused control, styled or not.
            let mut states = view.states;
            for (bit, on) in [
                (FOCUSED, self.focused == Some(id)),
                (FOCUS_WITHIN, self.focus_path.contains(&id)),
            ] {
                if let Some(next) = next_states(view.tracked, states, bit, on) {
                    states = next;
                }
            }
            if states != view.states {
                view.states = states;
                control.set_states(id, states);
            }
        }
    }

    pub(crate) fn reconcile(
        &mut self,
        tree: &mut Mounter,
        geometry: &[Geometry],
        control: &EngineControl,
    ) -> bool {
        let old_focus = self.focused;
        let active: Vec<_> = tree
            .modals
            .iter()
            .copied()
            .filter(|&id| crate::navigation::modal_visible(tree, id))
            .collect();
        let modal_changed = !self
            .modals
            .iter()
            .map(|modal| modal.id)
            .eq(active.iter().copied());
        if modal_changed {
            let previous = std::mem::take(&mut self.modals);
            let mut scope = previous.last().map_or(ROOT_ID, |modal| modal.id);
            if let Some(last) = previous.last()
                && !active.contains(&last.id)
            {
                let (restore, parent) = restoration(last.restore, last.parent, &previous, &active);
                scope = parent;
                let restored = restore.filter(|&id| {
                    self.candidates_in(tree, geometry, scope)
                        .iter()
                        .any(|g| g.id == id && !g.visible.is_empty())
                });
                self.focus(restored, tree, control);
            }
            for &id in &active {
                if let Some(old) = previous.iter().find(|modal| modal.id == id) {
                    let (restore, parent) =
                        restoration(old.restore, old.parent, &previous, &active);
                    self.modals.push(ModalFocus {
                        restore,
                        parent,
                        ..*old
                    });
                } else {
                    let first = self.candidates_in(tree, geometry, id).first().map(|g| g.id);
                    let modal = ModalFocus {
                        id,
                        parent: scope,
                        restore: self.focused,
                        initial: first.is_none(),
                    };
                    self.focus(first, tree, control);
                    if let Some(first) = first {
                        reveal(tree, geometry, first);
                    }
                    self.modals.push(modal);
                    scope = id;
                }
            }
        }
        if let Some(focused) = self.focused
            && !self
                .candidates(tree, geometry)
                .iter()
                .any(|g| g.id == focused)
        {
            // Gone with its layer (a sheet closed, an overlay let go): the
            // focus goes back to where it came into that layer from, or
            // from the layer that one was in, as a modal gives it back.
            let restored = (!contains(tree, ROOT_ID, focused))
                .then(|| self.layer_restore(tree, geometry))
                .flatten();
            // Covered by a backdrop (a sheet opened from it): the layer
            // over it gives it back when it goes, whether the focus went
            // into that layer or Escape closed it first.
            if restored.is_none()
                && contains(tree, ROOT_ID, focused)
                && let Some(cover) = covering_root(tree, geometry, focused)
            {
                self.layers.retain(|entry| entry.layer != cover);
                self.layers.push(LayerFocus {
                    layer: cover,
                    restore: focused,
                });
            }
            self.focus(restored, tree, control);
        } else if self.focused.is_none()
            && let Some(restored) = self.layer_restore(tree, geometry)
        {
            // The layer gone took no focus of its own (closed by Escape
            // with none in it): the stop it covered still takes it back.
            self.focus(Some(restored), tree, control);
        }
        self.layers
            .retain(|entry| contains(tree, ROOT_ID, entry.layer));
        if self.focused.is_none()
            && self.modals.last().is_some_and(|modal| modal.initial)
            && let Some(id) = self.candidates(tree, geometry).first().map(|g| g.id)
        {
            self.modals.last_mut().unwrap().initial = false;
            self.focus(Some(id), tree, control);
            reveal(tree, geometry, id);
        }
        let scope = crate::navigation::focus_scope(tree);
        let screens: Vec<_> = geometry
            .iter()
            .filter(|g| {
                input_scope(tree, g.id) == scope
                    && tree
                        .get(g.id)
                        .is_some_and(|view| view.kind == ViewKind::Screen)
            })
            .map(|g| g.id)
            .collect();
        if !modal_changed && self.focused.is_none() {
            let candidates = self.candidates(tree, geometry);
            let restored = screens
                .iter()
                .rev()
                .filter(|screen| !self.screens.contains(screen))
                .find_map(|screen| {
                    let (_, saved) = self.screen_focus.iter().find(|(seen, _)| seen == screen)?;
                    if let Some(id) = saved.filter(|id| {
                        candidates
                            .iter()
                            .any(|g| g.id == *id && !g.visible.is_empty())
                    }) {
                        Some((id, false))
                    } else {
                        candidates
                            .iter()
                            .find(|g| contains(tree, *screen, g.id))
                            .map(|g| (g.id, true))
                    }
                });
            if let Some((id, fallback)) = restored {
                self.focus(Some(id), tree, control);
                if fallback {
                    reveal(tree, geometry, id);
                }
            }
        }
        for &screen in &screens {
            if !self.screen_focus.iter().any(|(seen, _)| *seen == screen) {
                self.screen_focus.push((screen, None));
            }
        }
        self.apply_scroll_focus(tree, geometry, control);
        self.screens = screens;
        self.screen_focus
            .retain(|(screen, _)| tree.get(*screen).is_some());
        self.sync_states(tree, control);
        old_focus != self.focused || !tree.scrolled.is_empty()
    }

    /// The stop the latest layer gone from the tree took the focus from,
    /// walking back while that stop went too.
    fn layer_restore(&self, tree: &Mounter, geometry: &[Geometry]) -> Option<NodeId> {
        let candidates = self.candidates(tree, geometry);
        self.layers
            .iter()
            .rev()
            .filter(|entry| !contains(tree, ROOT_ID, entry.layer))
            .map(|entry| entry.restore)
            .find(|&id| {
                candidates
                    .iter()
                    .any(|g| g.id == id && !g.visible.is_empty())
            })
    }

    fn queue_scroll_focus(
        &mut self,
        geometry: &[Geometry],
        scroll: NodeId,
        position: FocusPosition,
    ) {
        let Some(viewport) = geometry.iter().find(|g| g.id == scroll) else {
            return;
        };
        let focused = geometry
            .iter()
            .find(|g| Some(g.id) == self.focused && !g.visible.is_empty())
            .unwrap_or(viewport);
        self.pending_scroll_focus = Some(ScrollFocus {
            scroll,
            anchor: Point::new(
                i32::from(focused.visible.x) - viewport.bounds.left,
                i32::from(focused.visible.y) - viewport.bounds.top,
            ),
            position,
        });
    }

    fn apply_scroll_focus(
        &mut self,
        tree: &mut Mounter,
        geometry: &[Geometry],
        control: &EngineControl,
    ) {
        let Some(request) = self.pending_scroll_focus.take() else {
            return;
        };
        let scope = crate::navigation::focus_scope(tree);
        let Some(viewport) = geometry.iter().find(|g| {
            g.id == request.scroll && !g.visible.is_empty() && input_scope(tree, g.id) == scope
        }) else {
            return;
        };
        let Some(scroll) = tree
            .get(request.scroll)
            .and_then(|view| view.scroll.as_ref())
        else {
            return;
        };
        if matches!(request.position, FocusPosition::RetainVisible)
            && self
                .focused
                .is_some_and(|id| geometry.iter().any(|g| g.id == id && !g.visible.is_empty()))
        {
            return;
        }
        let candidates: Vec<_> = self
            .candidates(tree, geometry)
            .into_iter()
            .filter(|g| {
                !g.visible.is_empty()
                    && (matches!(request.position, FocusPosition::RetainVisible)
                        || contains(tree, request.scroll, g.id))
            })
            .collect();
        let anchor = Point::new(
            viewport.bounds.left + request.anchor.x,
            viewport.bounds.top + request.anchor.y,
        );
        let next = candidates
            .iter()
            .copied()
            .min_by_key(|g| {
                let dx = (i32::from(g.visible.x) - anchor.x).unsigned_abs();
                let dy = (i32::from(g.visible.y) - anchor.y).unsigned_abs();
                if matches!(request.position, FocusPosition::RetainVisible) {
                    (dx.saturating_add(dy), dy)
                } else if scroll.horizontal {
                    (dx, dy)
                } else {
                    (dy, dx)
                }
            })
            .map(|g| g.id);
        self.focus(next, tree, control);
        if next.is_none() {
            self.pending_scroll_focus = Some(request);
        }
    }

    pub(crate) fn wheel(
        &mut self,
        mouse: crate::MouseInput,
        cx: &mut crate::input::PointerContext<'_>,
    ) -> Handled {
        let (area, cells, tree) = (cx.area, cx.cells, &*cx.tree);
        let crate::MouseKind::Wheel { x, y } = mouse.kind else {
            return Handled::Ignored;
        };
        let position = Position::new(mouse.column, mouse.row);
        if !area.contains(position) {
            return Handled::Ignored;
        }
        let scope = crate::navigation::focus_scope(tree);
        let unused = if scope == ROOT_ID {
            Handled::Ignored
        } else {
            Handled::Yes
        };
        let Some(hit) = cx
            .hits
            .iter()
            .rev()
            .find(|hit| hit.area.contains(position) && contains(tree, scope, hit.node))
        else {
            return unused;
        };
        let (mut x, mut y) = (f32::from(x), f32::from(y));
        let mut next = Some(hit.node);
        let path = std::iter::from_fn(move || {
            let id = next?;
            let view = tree.get(id)?;
            next = if id == scope { None } else { view.parent };
            Some((id, view))
        });
        // Keep the original notches and modifiers for the listener. Shift
        // and the terminal's scroll step only apply to native scrolling.
        if let Some(((id, view), takes)) = nsh_core::input::wheel_listener(
            path.clone(),
            |(_, v)| v.events.contains(EventKind::Wheel) && !v.props.accessibility.state.disabled,
            |(_, v)| v.scroll.is_some(),
        ) && let Some(g) = cx.geometry.get(view.geometry_index)
            && g.id == id
        {
            let page = crate::input::page_point(mouse, area, cells);
            cx.control.dispatch_event(
                id,
                EventKind::Wheel,
                EventPayload::Wheel(nsh_core::WheelEvent::new(
                    page - g.frame.origin,
                    page,
                    nsh_core::WheelDelta::Lines(Point::new(x, y)),
                    mouse.modifiers,
                )),
            );
            if takes
                && nsh_core::input::wheel_along(
                    view.props.pan_activation,
                    x.abs() > y.abs(),
                    mouse.modifiers.ctrl,
                )
            {
                return Handled::Yes;
            }
        }
        if mouse.modifiers.shift {
            x += y;
            y = 0.0;
        }
        let delta = Point::new(
            cells.width() * x * crate::input::WHEEL_COLUMNS,
            cells.height() * y * crate::input::WHEEL_ROWS,
        );
        let scrolls = path
            .filter_map(|(id, v)| Some((id, v.scroll.as_deref()?, v.frame.size)))
            .collect();
        let Some((id, scroll, _)) = nsh_core::input::scroll_target(
            scrolls,
            delta.x,
            delta.y,
            |(_, scroll, _)| Some(scroll.horizontal),
            |(_, scroll, size)| scroll.can_scroll(*size, delta),
            |(id, scroll, _)| {
                tree.get(*id)
                    .is_some_and(|v| v.events.contains(EventKind::ScrollIntent))
                    && scroll.behavior.enabled
            },
        ) else {
            return unused;
        };
        let to = if scroll.horizontal {
            let direction = if scroll.mirrored && x != 0.0 {
                -1.0
            } else {
                1.0
            };
            scroll.x
                + cells.width()
                    * crate::input::WHEEL_COLUMNS
                    * if x != 0.0 { x * direction } else { y }
        } else {
            scroll.y + delta.y
        };
        // The wheel scrolls the pane under the pointer and leaves the
        // keyboard focus where it is, in sight or not.
        scroll_intent(cx.tree, id, "scroll", cx.control);
        move_scroll(cx.tree, id, to);
        Handled::Yes
    }

    pub(crate) fn cursor(&self, tree: &Mounter, geometry: &[Geometry]) -> Option<Position> {
        let input = tree.get(self.focused?)?.input.as_ref()?;
        if !input.editable {
            return None;
        }
        if input.caret_hidden {
            return sink_cursor(tree, geometry, self.focused?);
        }
        let _ = geometry
            .iter()
            .find(|g| Some(g.id) == self.focused && !g.visible.is_empty())?;
        tree.get(self.focused?)?.field.as_ref()?.cursor()
    }

    pub(crate) fn has_focused_control(&self, tree: &Mounter) -> bool {
        self.focused
            .is_some_and(|id| match (tree.spans.get(&id), tree.get(id)) {
                (Some(span), _) => has_press(span.events),
                (None, Some(view)) => {
                    view.kind != ViewKind::Input
                        && !view.props.accessibility.state.disabled
                        && has_press(view.events)
                }
                (None, None) => false,
            })
    }

    pub(crate) fn shortcut(
        &self,
        tree: &Mounter,
        stroke: Keystroke,
        repeat: bool,
        command_key: bool,
        control: &EngineControl,
    ) -> bool {
        let found = self.find(tree, stroke, repeat, command_key);
        if let Some(id) = found.fired() {
            control.dispatch_event(
                ROOT_ID,
                EventKind::KeyCommand,
                EventPayload::Value(PayloadValue::Number(id as f64)),
            );
        }
        found.consumed()
    }

    /// Whether one of the app's bindings would take `stroke` (fire it or
    /// hear it), without firing it.
    #[cfg(feature = "dev")]
    pub(crate) fn binds(&self, tree: &Mounter, stroke: Keystroke, command_key: bool) -> bool {
        !matches!(self.find(tree, stroke, false, command_key), KeyMatch::None)
    }

    fn find(&self, tree: &Mounter, stroke: Keystroke, repeat: bool, command_key: bool) -> KeyMatch {
        let editing = self
            .focused
            .and_then(|id| tree.get(id))
            .is_some_and(|v| v.kind == ViewKind::Input);
        let focused_control = self.has_focused_control(tree);
        let mut found = tree
            .keymap
            .find_at(ROOT_ID, stroke, editing, focused_control, repeat);
        // A terminal that cannot report Cmd sends Ctrl for it on macOS: the
        // app's `mod-` / `cmd+` bindings take Ctrl there.
        if matches!(found, KeyMatch::None)
            && !command_key
            && crate::app::OS == nsh_core::platform::Os::MacOs
            && stroke.modifiers.ctrl
            && !stroke.modifiers.cmd
        {
            let mut command = stroke;
            command.modifiers.ctrl = false;
            command.modifiers.cmd = true;
            found = tree
                .keymap
                .find_at(ROOT_ID, command, editing, focused_control, repeat);
        }
        found
    }

    /// A key no binding took (`stroke`, or none the keymap can name) that
    /// types `key` (the terminal's character, in its case and layout:
    /// [`typed_text`]) goes to the app's bindings of typed characters (a
    /// list's typeahead, [`nsh_core::keymap::Keymap::find_typed`]); one
    /// that fires is reported with the text. True when the key is consumed.
    /// The terminal composes text itself: only what it committed comes.
    pub(crate) fn typed(
        &self,
        tree: &Mounter,
        key: &str,
        stroke: Option<Keystroke>,
        modifiers: nsh_core::keymap::Modifiers,
        repeat: bool,
        control: &EngineControl,
    ) -> bool {
        if !tree.keymap.takes_typed() {
            return false;
        }
        let Some(text) = typed_text(key) else {
            return false;
        };
        let editing = self
            .focused
            .and_then(|id| tree.get(id))
            .is_some_and(|v| v.kind == ViewKind::Input);
        let focused_control = self.has_focused_control(tree);
        // A binding passing the key through took it.
        if stroke.is_some_and(|stroke| {
            tree.keymap
                .find_at(ROOT_ID, stroke, editing, focused_control, repeat)
                != KeyMatch::None
        }) {
            return false;
        }
        let mut focus = nsh_core::keymap::KeyFocus::default();
        focus.editing = editing;
        focus.control = focused_control;
        match tree
            .keymap
            .find_typed(ROOT_ID, text, modifiers, focus, repeat, false)
        {
            KeyMatch::Fire(id) => {
                control.dispatch_event(
                    ROOT_ID,
                    EventKind::KeyCommand,
                    nsh_core::keymap::typed_payload(id, text),
                );
                true
            }
            KeyMatch::Held => true,
            KeyMatch::None | KeyMatch::Notify(_) => false,
        }
    }

    pub(crate) fn action(
        &mut self,
        action: Action,
        tree: &mut Mounter,
        geometry: &[Geometry],
        control: &EngineControl,
    ) -> Handled {
        match action {
            Action::Next | Action::Previous | Action::Left | Action::Right => {
                self.pending_scroll_focus = None;
                let mut candidates = self.candidates(tree, geometry);
                // Tab stays in the open popup of a trigger the focus is in
                // (a date picker's calendar, a menu): its box covers the
                // page's controls around the trigger, which would take the
                // focus unseen, and it stays open until Escape or a choice
                // closes it, which gives the focus back to the trigger. A
                // popup anchored to no stop of its own is a part of the
                // page, which Tab passes through, and arrows may leave a
                // popup for the column beside it, but for a menu's: Left
                // and Right on an item its menu does not take (no
                // submenu) would leave the menu open behind the focus.
                let in_menu = self
                    .focused
                    .and_then(|id| tree.get(id))
                    .is_some_and(|view| {
                        matches!(
                            view.props.accessibility.role,
                            nsh_core::AccessibilityRole::Menuitem
                                | nsh_core::AccessibilityRole::MenuItemCheckbox
                                | nsh_core::AccessibilityRole::MenuItemRadio
                        )
                    });
                if (matches!(action, Action::Next | Action::Previous) || in_menu)
                    && let Some(popup) = self
                        .focused
                        .and_then(|id| anchored_overlay(tree, id))
                        .filter(|&popup| triggered(tree, popup, &candidates))
                {
                    candidates.retain(|g| contains(tree, popup, g.id));
                }
                if candidates.is_empty() {
                    return if crate::navigation::focus_scope(tree) == ROOT_ID {
                        Handled::Ignored
                    } else {
                        Handled::Yes
                    };
                }
                let current = candidates.iter().position(|g| Some(g.id) == self.focused);
                // Out of a field with Escape, Tab goes on from it.
                let left_id = current.is_none().then_some(self.left).flatten();
                let left = left_id.and_then(|id| candidates.iter().position(|g| g.id == id));
                // A plain-text search point continues to the controls beside it
                // in tree order, so a sidebar on the same rows is not visited first;
                // so does a field left that is no stop of its own (a rich
                // editor's sink, no Cell wide: its content took the Tab).
                let point = self
                    .search_point
                    .filter(|&id| geometry.iter().any(|g| g.id == id))
                    .or(left_id.filter(|_| left.is_none()))
                    .and_then(|id| tree.get(id))
                    .map(|view| (view.tree_order, 0));
                let order = |g: &&Geometry| order(tree, g.id);
                let next = match (action, point) {
                    (Action::Next, Some(point)) if current.is_none() => {
                        candidates.iter().position(|g| order(g) > point).or(Some(0))
                    }
                    (Action::Previous, Some(point)) if current.is_none() => candidates
                        .iter()
                        .rposition(|g| order(g) < point)
                        .or(Some(candidates.len() - 1)),
                    (Action::Next | Action::Previous, _) => nsh_core::input::tab_stop(
                        current.or(left),
                        candidates.len(),
                        matches!(action, Action::Previous),
                        true,
                    ),
                    _ => current
                        .and_then(|index| {
                            let from = candidates[index];
                            candidates
                                .iter()
                                .enumerate()
                                .filter(|(_, to)| {
                                    to.bounds.top < from.bounds.bottom
                                        && from.bounds.top < to.bounds.bottom
                                        && if matches!(action, Action::Right) {
                                            to.bounds.left > from.bounds.left
                                        } else {
                                            to.bounds.left < from.bounds.left
                                        }
                                })
                                .min_by_key(|(_, to)| {
                                    (to.bounds.left - from.bounds.left).unsigned_abs()
                                })
                                .map(|(index, _)| index)
                        })
                        .or(current.is_none().then_some(0)),
                };
                if let Some(index) = next {
                    let id = candidates[index].id;
                    self.focus(Some(id), tree, control);
                    reveal(tree, geometry, id);
                }
                Handled::Yes
            }
            Action::Down | Action::Up => {
                self.vertical(matches!(action, Action::Down), tree, geometry, control)
            }
            Action::Activate => {
                if self.pending_scroll_focus.is_some() {
                    return Handled::Yes;
                }
                let candidates = self.candidates(tree, geometry);
                let Some(g) = candidates
                    .iter()
                    .find(|g| Some(g.id) == self.focused && !g.visible.is_empty())
                else {
                    return if crate::navigation::focus_scope(tree) == ROOT_ID {
                        Handled::Ignored
                    } else {
                        Handled::Yes
                    };
                };
                // A link takes Return as a click on its characters does.
                let events = match (tree.spans.get(&g.id), tree.get(g.id)) {
                    (Some(span), _) => span.events,
                    (None, Some(view)) => view.events,
                    (None, None) => return Handled::Ignored,
                };
                if !has_press(events) {
                    return Handled::Ignored;
                }
                // A keyboard activation has no pointer to report: no
                // payload, as the other backends and the headless driver
                // press a control from the keyboard, so an app's listener
                // reads it the same way everywhere (typed listeners and
                // scripts get `PressEvent::default()`, no clicks).
                for event in [EventKind::PressDown, EventKind::PressUp, EventKind::Press] {
                    if events.contains(event) {
                        control.dispatch_event(g.id, event, EventPayload::None);
                    }
                }
                Handled::Yes
            }
            Action::Back => {
                self.pending_scroll_focus = None;
                if crate::navigation::back(tree, control, true) {
                    Handled::Yes
                } else {
                    Handled::Ignored
                }
            }
            Action::PageDown | Action::PageUp | Action::Start | Action::End => {
                let target = self
                    .focused
                    .or(self.search_point)
                    .filter(|&id| {
                        geometry.iter().any(|g| g.id == id)
                            && input_scope(tree, id) == crate::navigation::focus_scope(tree)
                    })
                    .and_then(|id| scroll_ancestor(tree, id))
                    .or_else(|| {
                        geometry
                            .iter()
                            .find(|g| {
                                contains(tree, crate::navigation::focus_scope(tree), g.id)
                                    && tree.get(g.id).is_some_and(|v| v.scroll.is_some())
                            })
                            .map(|g| g.id)
                    });
                let Some(id) = target else {
                    return Handled::Ignored;
                };
                self.pending_scroll_focus = None;
                let intent = match action {
                    Action::Start => "start",
                    Action::End => "end",
                    _ => "scroll",
                };
                let candidates: Vec<_> = self
                    .candidates(tree, geometry)
                    .into_iter()
                    .filter(|g| contains(tree, id, g.id))
                    .map(|g| g.id)
                    .collect();
                if matches!(action, Action::Start | Action::End) {
                    let target = if matches!(action, Action::Start) {
                        candidates.first()
                    } else {
                        candidates.last()
                    };
                    if let Some(&target) = target {
                        scroll_intent(tree, id, intent, control);
                        self.focus(Some(target), tree, control);
                        reveal(tree, geometry, target);
                        return Handled::Yes;
                    }
                }
                let view = tree.get_mut(id).unwrap();
                let scroll = view.scroll.as_mut().unwrap();
                let (offset, max, page) = if scroll.horizontal {
                    (
                        scroll.x,
                        scroll.max(view.frame.size).x,
                        view.frame.size.width,
                    )
                } else {
                    (
                        scroll.y,
                        scroll.max(view.frame.size).y,
                        view.frame.size.height,
                    )
                };
                let to = match action {
                    Action::PageDown => offset + page,
                    Action::PageUp => offset - page,
                    Action::Start => nsh_core::Points::ZERO,
                    Action::End => max,
                    _ => unreachable!(),
                };
                if !candidates.is_empty() {
                    self.queue_scroll_focus(geometry, id, FocusPosition::Nearest);
                }
                scroll_intent(tree, id, intent, control);
                move_scroll(tree, id, to);
                Handled::Yes
            }
            Action::Quit => {
                tree.exit = true;
                Handled::Yes
            }
            Action::Search(_) => Handled::Ignored,
        }
    }
}

impl Keyboard {
    /// Down / Up: the nearest control below / above the focused one, the
    /// one in an overlapping column first; with none focused, the first /
    /// last one in sight, in an open anchored popup when there is one. A control out of sight is approached one wheel
    /// step at a time while the scroll view around can still scroll there,
    /// and focus follows what is in sight then.
    fn vertical(
        &mut self,
        down: bool,
        tree: &mut Mounter,
        geometry: &[Geometry],
        control: &EngineControl,
    ) -> Handled {
        self.pending_scroll_focus = None;
        let scope = crate::navigation::focus_scope(tree);
        let unused = if scope == ROOT_ID {
            Handled::Ignored
        } else {
            Handled::Yes
        };
        let candidates = self.candidates(tree, geometry);
        let current = candidates
            .iter()
            .copied()
            .find(|g| Some(g.id) == self.focused);
        let best = match current {
            Some(from) => candidates
                .iter()
                .copied()
                .filter(|to| {
                    to.id != from.id
                        && if down {
                            to.bounds.top >= from.bounds.bottom
                        } else {
                            to.bounds.bottom <= from.bounds.top
                        }
                })
                .min_by_key(|to| {
                    let gap = if down {
                        to.bounds.top - from.bounds.bottom
                    } else {
                        from.bounds.top - to.bounds.bottom
                    };
                    let overlaps =
                        to.bounds.left < from.bounds.right && from.bounds.left < to.bounds.right;
                    (
                        !overlaps,
                        gap,
                        (to.bounds.left - from.bounds.left).unsigned_abs(),
                    )
                }),
            None => {
                // A popup opened by a click (a menu, a select) holds what
                // the arrows are for: enter it before the page around.
                let in_popup = |g: &&Geometry| in_anchored_overlay(tree, g.id);
                let popup = candidates
                    .iter()
                    .any(|g| !g.visible.is_empty() && in_popup(g));
                let visible = candidates
                    .iter()
                    .copied()
                    .filter(|g| !g.visible.is_empty() && (!popup || in_popup(g)));
                if down {
                    visible.min_by_key(|g| (g.bounds.top, g.bounds.left))
                } else {
                    visible.max_by_key(|g| (g.bounds.bottom, -g.bounds.left))
                }
            }
        };
        if let Some(to) = best
            && !to.visible.is_empty()
        {
            self.focus(Some(to.id), tree, control);
            reveal(tree, geometry, to.id);
            return Handled::Yes;
        }
        // Out of sight or nothing there: scroll toward it.
        let from = self
            .focused
            .filter(|&id| geometry.iter().any(|g| g.id == id))
            .or(best.map(|g| g.id));
        let scroll = from
            .and_then(|id| vertical_scroll(tree, id, down))
            .or_else(|| {
                geometry
                    .iter()
                    .filter(|g| !g.visible.is_empty() && contains(tree, scope, g.id))
                    .find_map(|g| vertical_scroll(tree, g.id, down).filter(|&id| id == g.id))
            });
        let Some(id) = scroll else {
            if let Some(to) = best {
                self.focus(Some(to.id), tree, control);
                reveal(tree, geometry, to.id);
                return Handled::Yes;
            }
            return unused;
        };
        let Some(viewport) = geometry.iter().find(|g| g.id == id) else {
            return unused;
        };
        // A control within one step comes into sight as it takes focus.
        if let Some(to) = best
            && contains(tree, id, to.id)
            && if down {
                to.bounds.bottom - viewport.bounds.bottom
            } else {
                viewport.bounds.top - to.bounds.top
            } <= crate::input::WHEEL_ROWS as i32
        {
            self.focus(Some(to.id), tree, control);
            reveal(tree, geometry, to.id);
            return Handled::Yes;
        }
        let rows = (viewport.bounds.bottom - viewport.bounds.top).max(1) as f32;
        let row = viewport.frame.size.height / rows;
        let view = tree.get(id).unwrap();
        let offset = view.scroll.as_ref().unwrap().y;
        let step = row * crate::input::WHEEL_ROWS;
        self.queue_scroll_focus(geometry, id, FocusPosition::RetainVisible);
        move_scroll(tree, id, if down { offset + step } else { offset - step });
        Handled::Yes
    }
}

/// The innermost vertical scroll view around `id` (itself included) that
/// can still scroll down (`down`) or up.
fn vertical_scroll(tree: &Mounter, id: NodeId, down: bool) -> Option<NodeId> {
    let mut id = host(tree, id);
    loop {
        let view = tree.get(id)?;
        if let Some(scroll) = view.scroll.as_ref()
            && !scroll.horizontal
        {
            let max = scroll.max(view.frame.size).y;
            if (down && scroll.y < max) || (!down && scroll.y > nsh_core::Points::ZERO) {
                return Some(id);
            }
        }
        id = view.parent?;
    }
}

fn scroll_ancestor(tree: &Mounter, id: NodeId) -> Option<NodeId> {
    let mut id = host(tree, id);
    loop {
        let view = tree.get(id)?;
        if view.scroll.is_some() {
            return Some(id);
        }
        id = view.parent?;
    }
}

pub(crate) fn scroll_intent(
    tree: &Mounter,
    id: NodeId,
    intent: &'static str,
    control: &EngineControl,
) {
    if tree
        .get(id)
        .is_some_and(|view| view.events.contains(EventKind::ScrollIntent))
    {
        control.dispatch_event(
            id,
            EventKind::ScrollIntent,
            EventPayload::Map(vec![("intent", PayloadValue::Str(intent.into()))]),
        );
    }
}

pub(crate) fn move_scroll(
    tree: &mut Mounter,
    id: NodeId,
    to: nsh_core::Points,
) -> nsh_core::Points {
    let view = tree.get_mut(id).unwrap();
    let scroll = view.scroll.as_mut().unwrap();
    let max = scroll.max(view.frame.size);
    let (offset, max) = if scroll.horizontal {
        (&mut scroll.x, max.x)
    } else {
        (&mut scroll.y, max.y)
    };
    let old = *offset;
    *offset = to.max(nsh_core::Points::ZERO).min(max);
    let delta = *offset - old;
    if delta != nsh_core::Points::ZERO && !tree.scrolled.contains(&id) {
        tree.scrolled.push(id);
    }
    delta
}

fn reveal(tree: &mut Mounter, geometry: &[Geometry], id: NodeId) {
    if let Some(target) = geometry.iter().find(|g| g.id == id) {
        reveal_frame(tree, geometry, id, target.frame);
    }
}

/// Scrolls the Scroll views around `id` until `frame`, in the surface's points, is in sight.
pub(crate) fn reveal_frame(
    tree: &mut Mounter,
    geometry: &[Geometry],
    id: NodeId,
    frame: nsh_core::Bounds<nsh_core::Points>,
) {
    let mut origin = frame.origin;
    let mut parent = parent(tree, id);
    while let Some(id) = parent {
        let view = tree.get(id).unwrap();
        parent = view.parent;
        let Some(scroll) = &view.scroll else {
            continue;
        };
        let Some(g) = geometry.iter().find(|g| g.id == id) else {
            continue;
        };
        let horizontal = scroll.horizontal;
        let relative = origin - g.frame.origin + g.scroll_origin - scroll.origin();
        let (start, len, viewport, offset) = if horizontal {
            (
                relative.x,
                frame.size.width,
                view.frame.size.width,
                scroll.x,
            )
        } else {
            (
                relative.y,
                frame.size.height,
                view.frame.size.height,
                scroll.y,
            )
        };
        if start < nsh_core::Points::ZERO || start + len > viewport {
            let delta = if horizontal {
                nsh_core::scroll::reveal_delta(start, start + len, viewport)
            } else {
                let centered_start = (viewport - len) / 2.0;
                // Oversized spans keep the core's margin and start-first policy.
                start - centered_start
                    + nsh_core::scroll::reveal_delta(centered_start, centered_start + len, viewport)
            };
            // The terminal scrolls by whole Cells: the nearest offset that still
            // shows the span when it fits.
            let cells = if horizontal {
                g.bounds.right - g.bounds.left
            } else {
                g.bounds.bottom - g.bounds.top
            };
            let to = snap(offset + delta, viewport, cells, start + offset, len);
            let moved = move_scroll(tree, id, to);
            if horizontal {
                origin.x -= moved;
            } else {
                origin.y -= moved;
            }
        }
    }
}

/// `to`, an offset of a viewport `viewport` long that is `cells` Cells, on
/// whole Cells: the nearest (an exact half back), moved a Cell further when
/// that leaves part of the span (`start` from the content's start, `len`
/// long) out of sight while it fits.
fn snap(
    to: nsh_core::Points,
    viewport: nsh_core::Points,
    cells: i32,
    start: nsh_core::Points,
    len: nsh_core::Points,
) -> nsh_core::Points {
    if cells <= 0 {
        return to;
    }
    let unit = viewport.0 / cells as f32;
    let units = to.0 / unit;
    let whole = units.floor();
    let mut snapped = if units - whole > 0.5 + 1.0e-4 {
        whole + 1.0
    } else {
        whole
    } * unit;
    if len.0 <= viewport.0 + 1.0e-4 {
        if start.0 - snapped < -1.0e-4 {
            snapped -= unit;
        } else if start.0 + len.0 - snapped > viewport.0 + 1.0e-4 {
            snapped += unit;
        }
    }
    nsh_core::Points(snapped.max(0.0))
}

pub(crate) fn input_scope(tree: &Mounter, id: NodeId) -> NodeId {
    let mut id = host(tree, id);
    while let Some(view) = tree.get(id) {
        if view.kind == ViewKind::Modal {
            return id;
        }
        let Some(parent) = view.parent else {
            break;
        };
        id = parent;
    }
    ROOT_ID
}

fn restoration(
    mut restore: Option<NodeId>,
    mut parent: NodeId,
    previous: &[ModalFocus],
    active: &[NodeId],
) -> (Option<NodeId>, NodeId) {
    while parent != ROOT_ID && !active.contains(&parent) {
        let Some(modal) = previous.iter().find(|modal| modal.id == parent) else {
            return (None, ROOT_ID);
        };
        restore = modal.restore;
        parent = modal.parent;
    }
    (restore, parent)
}
