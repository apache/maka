//! Scroll views: the Windows side of [`nsh_core::scroll`], which holds
//! their offsets, wheel / touchpad / touch / keyboard scrolling with
//! momentum, snapping, the core's scroll requests and scroll events.
//!
//! [`crate::render`] draws the children at [`ViewState::child_origin`],
//! which follows the offset. Every change of the offset reaches
//! [`Host::moved`], which redraws, pins the sticky cells and feeds the
//! native scroll value in the same frame. Reports are coalesced to one per
//! frame by the view's frame client ([`Surface::on_frame`]), which also
//! runs glides, animated scrolls, the indicator's fade and the refresh
//! spinner, and stops when none of them is left.
//!
//! Here are what Direct2D and the view tree do: drawing the indicator and
//! the refresh spinner, the sticky cells' views, and finding the scroll
//! view a key or a focused field moves. Mirrored (right to left)
//! horizontal lists keep their offsets left to right:
//! [`ViewState::child_origin`] places each child at the mirror image of
//! its frame, and keys are mirrored here.

use std::{cell::Cell, rc::Rc};

use nsh_core::{
    Color, Command, EventKind, EventPayload, NodeId, Point, Points, ScrollBehavior, Size,
    StickyCell, ViewKind,
    geometry::{Percentage, Radians, point},
    scroll::{
        self as shared, EdgeFade, INDICATOR_THICK, KeyMove, ScrollHost, ScrollState,
        wheel_glide::Notches,
    },
};
use rustc_hash::FxHashSet;
use windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT;

use crate::{
    geom::Mat4,
    input::KeyEvent,
    render::{DrawCx, rect_f},
    surface::{Next, Surface},
    view::{NshView, ViewState},
};

/// A scroll view and its surface, as [`nsh_core::scroll`] drives them.
struct Host<'a> {
    surface: &'a Rc<Surface>,
    view: &'a NshView,
    started: Cell<bool>,
}

impl<'a> Host<'a> {
    fn new(surface: &'a Rc<Surface>, view: &'a NshView) -> Self {
        Self {
            surface,
            view,
            started: Cell::new(false),
        }
    }
}

impl ScrollHost for Host<'_> {
    fn scroll<R>(&self, f: impl FnOnce(&ScrollState, Size<Points>) -> R) -> Option<R> {
        let state = self.view.state();
        let size = state.frame.size;
        state.scroll.as_ref().map(|s| f(s, size))
    }

    fn scroll_mut<R>(&self, f: impl FnOnce(&mut ScrollState, Size<Points>) -> R) -> Option<R> {
        let mut state = self.view.state_mut();
        let size = state.frame.size;
        state.scroll.as_mut().map(|s| f(s, size))
    }

    fn now(&self) -> f64 {
        self.surface.clock() * 1000.0
    }

    fn listens(&self, kind: EventKind) -> bool {
        self.view.state().events.contains(kind)
    }

    fn event(&self, kind: EventKind, payload: EventPayload) {
        self.surface.event(self.view.id(), kind, payload);
    }

    fn report(&self, offset: Point<Points>, applied: u32) {
        let id = self.view.id();
        self.surface.control(|c| c.scroll(id, offset, applied));
    }

    fn key_scrolled(&self, key_move: KeyMove) {
        let id = self.view.id();
        self.surface.control(|c| c.key_scrolled(id, key_move));
    }

    fn report_zoom(&self, scale: f32) {
        let id = self.view.id();
        self.surface.control(|c| c.zoom(id, scale));
    }

    fn moved(&self, offset: Point<Points>) {
        self.view.moved();
        pin_sticky(self.surface, self.view);
        pin_descendant_bars(self.surface, self.view);
        crate::selectable_view::invalidate_cache(self.surface.key());
        crate::input::content_moved(self.surface, Some(self.view));
        crate::text_input::focused_scrolled(self.surface);
        let scrolled =
            self.surface
                .anim
                .borrow_mut()
                .scrolled(self.view.id(), offset.x.0, offset.y.0);
        if scrolled && self.surface.mounter.try_borrow().is_ok() {
            // While a batch is applied the surface writes animations after it.
            self.surface.write_animations();
        }
    }

    fn pulled(&self, distance: Points) {
        let pulled = self
            .surface
            .anim
            .borrow_mut()
            .pulled(self.view.id(), distance);
        if pulled && self.surface.mounter.try_borrow().is_ok() {
            self.surface.write_animations();
        }
    }

    fn relayout(&self) {
        self.view.moved();
        pin_sticky(self.surface, self.view);
        pin_descendant_bars(self.surface, self.view);
        crate::selectable_view::invalidate_cache(self.surface.key());
        crate::input::content_moved(self.surface, None);
    }

    fn redraw(&self) {
        self.view.changed();
    }

    fn attached(&self) -> bool {
        self.view.attached()
    }

    fn start_ticking(&self) {
        self.started.set(true);
        let view = self.view.clone();
        // The first frame comes by now even without frames: it pulls back
        // an offset past the end of the content.
        self.surface.on_frame(move |surface, now| {
            let host = Host::new(surface, &view);
            if !view.attached() {
                // Removed: nothing draws it; a later move starts again.
                shared::detached(&host);
                return Next::Done;
            }
            let now = now * 1000.0;
            if !shared::frame(&host, now) {
                return Next::Done;
            }
            // `None`: only drawing is left (the indicator's fade, the
            // refresh spinner), or input it waits for (a touchpad's end).
            shared::deadline(&host, now).map_or(Next::Frame, |ms| Next::At(ms / 1000.0))
        });
    }

    fn wake_after(&self, ms: u64) -> bool {
        let weak = Rc::downgrade(self.surface);
        let view = self.view.clone();
        crate::input::after_ms(ms, move || {
            if let Some(surface) = weak.upgrade() {
                shared::hold_ended(&Host::new(&surface, &view));
            }
        })
    }

    fn settled(&self) {
        let id = self.view.id();
        if self.surface.anim.borrow_mut().scroll_ended(id) {
            self.surface.ensure_ticking();
        }
    }
}

/// Whether `view` is a scroll view the user can scroll by `(dx, dy)`
/// ([`ScrollState::can_scroll`]). Input uses it to pick which of nested
/// scroll views a wheel moves.
pub(crate) fn can_scroll(view: &NshView, dx: f32, dy: f32) -> bool {
    let state = view.state();
    state
        .scroll
        .as_ref()
        .is_some_and(|s| s.can_scroll(state.frame.size, point(Points(dx), Points(dy))))
}

// Sticky cells.

/// Calls `f` with the view of node `id` in `view` (a child, or for a list
/// in the scroll view's viewport, the list's).
fn with_cell(surface: &Surface, view: &NshView, id: nsh_core::NodeId, f: impl FnOnce(&NshView)) {
    if let Ok(mounter) = surface.mounter.try_borrow() {
        if let Some(cell) = &mounter.views.get(id) {
            f(cell);
        }
        return;
    }
    // While a batch is applied: look among the children, then deeper (the
    // cells of a list in the scroll view's viewport are in the list).
    let mut views = view.with_children(|c| c.to_vec());
    if let Some(cell) = views.iter().find(|c| c.id() == id) {
        f(cell);
        return;
    }
    while let Some(v) = views.pop() {
        if v.id() == id {
            f(&v);
            return;
        }
        views.extend(v.with_children(|c| c.to_vec()));
    }
}

/// Translates the sticky cells to the offset.
fn pin_sticky(surface: &Surface, view: &NshView) {
    let bar_shift = {
        let state = view.state();
        let Some(s) = &state.scroll else { return };
        if s.sticky.is_empty() {
            return;
        }
        if s.sticky.iter().any(|c| c.pinned) {
            let frame_size = state.frame.size;
            let horizontal = s.horizontal;
            drop(state);
            shared::visible_bar_shift(frame_size, view.visible_bounds(), horizontal)
        } else {
            Point::default()
        }
    };
    let state = view.state();
    let Some(s) = &state.scroll else { return };
    // An animated offset is the graph's (pinned again with its frames,
    // `pin_animated_sticky`, when it is being written).
    let anim = surface.anim.try_borrow().ok();
    let value = |n| anim.as_ref().map_or(0.0, |a| a.value(n));
    let origin = s.origin();
    for c in &s.sticky {
        let extra = c.offset.map_or(0.0, value);
        let mut shift = c.shift(origin, s.horizontal, Points(extra));
        if c.pinned {
            shift.x += bar_shift.x;
            shift.y += bar_shift.y;
        }
        let shift = (shift.x.0, shift.y.0);
        with_cell(surface, view, c.cell, |cell| {
            let mut cs = cell.state_mut();
            if cs.shift != shift {
                cs.shift = shift;
                drop(cs);
                cell.moved();
                crate::selectable_view::invalidate_cache(surface.key());
            }
        });
    }
}

/// Nested built-in bars follow a parent that scrolled or resized: only
/// branches holding a scroll view (`scroll_count`) are walked.
fn pin_descendant_bars(surface: &Surface, view: &NshView) {
    if view.scroll_count() <= u32::from(view.state().scroll.is_some()) {
        return;
    }
    visit_nested_scrolls(view, &mut |child| {
        pin_sticky(surface, child);
    });
}

fn visit_nested_scrolls(view: &NshView, f: &mut impl FnMut(&NshView)) {
    view.with_children(|children| {
        for child in children {
            let nested = child.scroll_count();
            if nested == 0 {
                continue;
            }
            let itself = u32::from(child.state().scroll.is_some());
            if itself != 0 {
                f(child);
            }
            if nested > itself {
                visit_nested_scrolls(child, f);
            }
        }
    });
}

/// Whether scroll view `view` pins a built-in bar (a cell kept on the part
/// of the view in sight, [`StickyCell::pinned`]).
fn has_bar(view: &NshView) -> bool {
    view.state()
        .scroll
        .as_ref()
        .is_some_and(|s| s.sticky.iter().any(|c| c.pinned))
}

/// Pins every built-in bar in the trees of `roots` again. Where a scroll
/// view is in sight also follows its ancestors' frames, shifts and
/// transforms, which move it without a call to its own host: the batch
/// that changed them, an animation frame or a navigation or layout
/// transition's frame calls this once it is done. Only branches holding a
/// scroll view are walked (`scroll_count`).
pub(crate) fn pin_bars(surface: &Surface, roots: impl IntoIterator<Item = NshView>) {
    for root in roots {
        if root.scroll_count() == 0 {
            continue;
        }
        if has_bar(&root) {
            pin_sticky(surface, &root);
        }
        visit_nested_scrolls(&root, &mut |view| {
            if has_bar(view) {
                pin_sticky(surface, view);
            }
        });
    }
}

/// [`pin_bars`] for the surface's root and its windows' roots, outside a
/// batch.
pub(crate) fn pin_all_bars(surface: &Surface) {
    let roots: Vec<NshView> = {
        let Ok(mounter) = surface.mounter.try_borrow() else {
            return;
        };
        std::iter::once(mounter.root.clone())
            .chain(
                crate::app_window::ids(surface)
                    .into_iter()
                    .filter_map(|id| mounter.views.get(id)),
            )
            .collect()
    };
    pin_bars(surface, roots);
}

/// Pins again the sticky cells of the scroll views whose cells stick an
/// animated value further in, after the graph's values were written.
pub(crate) fn pin_animated_sticky(surface: &Surface) {
    let views: Vec<u32> = surface.anim.borrow().sticky_views().to_vec();
    for id in views {
        let view = surface
            .mounter
            .try_borrow()
            .ok()
            .and_then(|m| m.views.get(id));
        if let Some(view) = view {
            pin_sticky(surface, &view);
        }
    }
}

/// Whether scroll view `view` currently has any sticky cells.
pub(crate) fn has_sticky(view: &NshView) -> bool {
    view.state()
        .scroll
        .as_ref()
        .is_some_and(|s| !s.sticky.is_empty())
}

/// Keeps the sticky cells last among `view`'s children, so they draw (and
/// take pointers) above the other cells.
pub(crate) fn front_sticky(view: &NshView) {
    enum StickyIds {
        Small([NodeId; 8], usize),
        Set(FxHashSet<NodeId>),
    }
    let sticky = {
        let state = view.state();
        let Some(s) = &state.scroll else { return };
        if s.sticky.is_empty() {
            return;
        }
        if s.sticky.len() > 8 {
            StickyIds::Set(s.sticky.iter().map(|c| c.cell).collect())
        } else {
            let mut ids = [0; 8];
            for (dst, c) in ids.iter_mut().zip(&s.sticky) {
                *dst = c.cell;
            }
            StickyIds::Small(ids, s.sticky.len())
        }
    };
    view.move_children_to_end(|v| {
        let id = v.id();
        match &sticky {
            StickyIds::Small(ids, len) => ids[..*len].contains(&id),
            StickyIds::Set(set) => set.contains(&id),
        }
    });
}

// Mount items.

/// `ScrollConfig`.
pub(crate) fn config(
    surface: &Rc<Surface>,
    view: &NshView,
    horizontal: bool,
    indicator: bool,
    replaced: bool,
    mirrored: bool,
) {
    run(surface, view, |host| {
        shared::config(host, horizontal, indicator, replaced, mirrored);
    });
}

/// `ScrollContent`.
pub(crate) fn content(surface: &Rc<Surface>, view: &NshView, size: Size<Points>) {
    run(surface, view, |host| shared::content(host, size));
}

/// The scroll view's frame changed size (nothing for other views).
pub(crate) fn resized(surface: &Rc<Surface>, view: &NshView) {
    run(surface, view, shared::resized);
    // Its own bar sits on its visible part, which its size changes too (the
    // shared logic only pins it again when the offset moves).
    if has_bar(view) {
        pin_sticky(surface, view);
    }
    // Nested bars sit on the visible part of a taller view: a clipping
    // ancestor that changed size moves that part.
    if view.state().clips() {
        pin_descendant_bars(surface, view);
    }
}

/// `ScrollBy`.
pub(crate) fn scroll_by(surface: &Rc<Surface>, view: &NshView, dx: f32, dy: f32) {
    shared::scroll_by(&Host::new(surface, view), point(Points(dx), Points(dy)));
}

/// `StickyCells`. Returns whether `view` now has any sticky cells (caller
/// defers [`front_sticky`] to the end of the batch).
pub(crate) fn sticky(surface: &Rc<Surface>, view: &NshView, cells: Vec<StickyCell>) -> bool {
    let has_sticky = !cells.is_empty();
    let old = {
        let mut state = view.state_mut();
        let Some(s) = state.scroll.as_mut() else {
            return false;
        };
        std::mem::replace(&mut s.sticky, cells)
    };
    // Cells no longer sticky go back to their frames.
    for c in old {
        let still = view
            .state()
            .scroll
            .as_ref()
            .is_some_and(|s| s.sticky.iter().any(|n| n.cell == c.cell));
        if !still {
            with_cell(surface, view, c.cell, |cell| {
                cell.state_mut().shift = (0.0, 0.0);
                cell.moved();
            });
        }
    }
    pin_sticky(surface, view);
    has_sticky
}

/// `ScrollBehavior`.
pub(crate) fn behavior(surface: &Rc<Surface>, view: &NshView, behavior: &ScrollBehavior) {
    let fade = view.state().scroll.as_ref().map(|s| s.behavior.fading_edge);
    run(surface, view, |host| shared::behavior(host, behavior));
    // The fade is drawn from the behavior alone: the shared logic has
    // nothing to move or lay out for it, so it is redrawn here.
    if fade.is_some_and(|f| f != behavior.fading_edge) {
        view.changed();
    }
}

/// `Refreshing`.
pub(crate) fn refreshing(surface: &Rc<Surface>, view: &NshView, refreshing: bool) {
    run(surface, view, |host| shared::refreshing(host, refreshing));
}

/// Runs `f` on `view`'s [`Host`], waking [`Surface::keep_deadline`] when a
/// finite scroll motion joins an already-ticking drawing-only client (such as
/// a fade or refresh spinner).
fn run<'a, R>(surface: &'a Rc<Surface>, view: &'a NshView, f: impl FnOnce(&Host<'a>) -> R) -> R {
    let host = Host::new(surface, view);
    let out = f(&host);
    if !host.started.get()
        && let Some(ms) = shared::deadline(&host, host.now())
    {
        surface.note_frame_deadline(ms / 1000.0);
    }
    out
}

/// `scrollTo` and `scrollToEnd`.
pub(crate) fn command(surface: &Rc<Surface>, view: &NshView, command: &Command) {
    run(surface, view, |host| shared::command(host, command));
}

// Input.

/// Whether a pinch over `view` zooms it: a scroll view the app lets zoom.
pub(crate) fn pinches(surface: &Rc<Surface>, view: &NshView) -> bool {
    view.kind() == ViewKind::Scroll && shared::pinches(&Host::new(surface, view))
}

/// A pinch (two fingers, or a touchpad's or Ctrl + wheel's) over `view`
/// ([`pinches`]) began.
pub(crate) fn pinch_begin(surface: &Rc<Surface>, view: &NshView) {
    shared::pinch_begin(&Host::new(surface, view));
}

/// The pinch is at `scale` times the zoom it began at, around `(x, y)`
/// (`view`'s coordinates); past the limits it rubber-bands.
pub(crate) fn pinch(surface: &Rc<Surface>, view: &NshView, scale: f32, x: f32, y: f32) {
    shared::pinch(
        &Host::new(surface, view),
        scale,
        point(Points(x), Points(y)),
    );
}

/// The pinch around `(x, y)` ended: past the limits it springs back.
pub(crate) fn pinch_end(surface: &Rc<Surface>, view: &NshView, x: f32, y: f32) {
    run(surface, view, |host| {
        shared::pinch_end(host, point(Points(x), Points(y)));
    });
}

/// A pointer went down in `view`: a running glide or snap after a fling stops
/// where it is, as a finger catches one on iOS. Whether it caught one.
pub(crate) fn catch(surface: &Rc<Surface>, view: &NshView) -> bool {
    shared::catch(&Host::new(surface, view))
}

/// A finger or pen drag starts scrolling `view` (the mouse never drags
/// content).
pub(crate) fn drag_begin(surface: &Rc<Surface>, view: &NshView) {
    shared::drag_begin(&Host::new(surface, view));
}

/// The drag moved by `(dx, dy)` points since the last move (content
/// follows the pointer: positive scrolls toward the start).
pub(crate) fn drag_move(surface: &Rc<Surface>, view: &NshView, dx: f32, dy: f32) {
    shared::drag_move(&Host::new(surface, view), point(Points(dx), Points(dy)));
}

/// The drag ended with a velocity (points per second): a glide follows.
pub(crate) fn drag_end(surface: &Rc<Surface>, view: &NshView, vx: f32, vy: f32) {
    run(surface, view, |host| shared::drag_end(host, vx, vy));
}

/// The scroll view left the tree: cancel any active drag, thumb, wheel, or
/// zoom gesture without firing release actions or duplicating frame callbacks,
/// clamping rubber-banded zoom and offset back to rest limits.
pub(crate) fn cancel_input(surface: &Rc<Surface>, view: &NshView) {
    shared::cancel_input(&Host::new(surface, view));
}

/// True when [`draw_indicator`] may draw something for `state` (its
/// indicator shows, or it is pulled down).
pub(crate) fn indicates(state: &ViewState) -> bool {
    state.scroll.as_ref().is_some_and(ScrollState::indicates)
}

/// The opacity mask that fades a scroll view's content at the ends of its
/// axis (`fadingEdgeLength`), as it is scrolled now: `None` when neither
/// end fades, so nothing is pushed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ContentFade {
    /// Along the x axis (else the y axis).
    pub(crate) horizontal: bool,
    /// The viewport's length along the axis: the stops run over it, from
    /// the view's own edges (not the content inset).
    pub(crate) length: f32,
    /// `(opacity, position)` stops, positions in `0..=1` along the axis.
    pub(crate) stops: [(f32, f32); 4],
}

/// `state`'s [`ContentFade`], from its offset, viewport and content now.
///
/// A mirrored horizontal scroll view counts its offset from the right:
/// what lies past its left edge is the content past its far end.
pub(crate) fn content_fade(state: &ViewState) -> Option<ContentFade> {
    let s = state.scroll.as_ref()?;
    let fade = s.behavior.fading_edge;
    if fade.is_none() {
        return None;
    }
    let size = state.frame.size;
    let max = s.max(size);
    let (viewport, max, offset) = if s.horizontal {
        let offset = if s.mirrored { max.x - s.x } else { s.x };
        (size.width, max.x, offset)
    } else {
        (size.height, max.y, s.y)
    };
    let (start, end) = shared::fading_edges(fade, viewport, viewport + max, offset);
    let stops = fade_stops(start, end, viewport.0)?;
    Some(ContentFade {
        horizontal: s.horizontal,
        length: viewport.0,
        stops,
    })
}

/// The mask's `(opacity, position)` stops over a viewport `viewport` long:
/// the edge's opacity at each end, full opacity `length` points in. `None`
/// when neither end shows a fade.
pub(crate) fn fade_stops(start: EdgeFade, end: EdgeFade, viewport: f32) -> Option<[(f32, f32); 4]> {
    if !(start.is_visible() || end.is_visible()) || viewport <= 0.0 {
        return None;
    }
    // Each length is at most half the viewport, so the stops stay in order.
    let at = |length: Points| (length.0 / viewport).clamp(0.0, 0.5);
    Some([
        (start.edge_opacity(), 0.0),
        (1.0, at(start.length)),
        (1.0, 1.0 - at(end.length)),
        (end.edge_opacity(), 1.0),
    ])
}

/// Whether `child` of scroll view `state` is chrome over its viewport, not
/// content: the built-in scroll bar the core places last in the view,
/// which it pins to the viewport on both axes (the only cells pinned so).
/// The fade leaves it alone, as it does the platform's indicator.
pub(crate) fn pinned_to_viewport(state: &ViewState, child: NodeId) -> bool {
    state
        .scroll
        .as_ref()
        .is_some_and(|s| s.sticky.iter().any(|c| c.pinned && c.cell == child))
}

/// Whether a mouse press at `(x, y)` (view coordinates) grabs `view`'s
/// indicator, faded out or not: on the desktop it is a scroll bar.
pub(crate) fn grabs_thumb(view: &NshView, x: f32, y: f32) -> bool {
    let state = view.state();
    state.scroll.as_ref().is_some_and(|s| {
        s.grabs_thumb_within(
            state.frame.size,
            view.visible_bounds(),
            point(Points(x), Points(y)),
        )
    })
}

/// Reveal the indicator when the pointer reaches its draggable thumb.
/// Moving over content must not restart the indicator's fade timer.
pub(crate) fn hovered(surface: &Rc<Surface>, view: &NshView, x: f32, y: f32) {
    if !grabs_thumb(view, x, y) {
        return;
    }
    shared::hovered(&Host::new(surface, view));
}

/// The mouse grabbed `view`'s indicator ([`grabs_thumb`]).
pub(crate) fn thumb_begin(surface: &Rc<Surface>, view: &NshView) {
    shared::thumb_begin(&Host::new(surface, view));
}

/// The grabbed indicator was dragged by `(dx, dy)` points since it was
/// grabbed.
pub(crate) fn thumb_move(surface: &Rc<Surface>, view: &NshView, dx: f32, dy: f32) {
    shared::thumb_move(&Host::new(surface, view), point(Points(dx), Points(dy)));
}

/// The grabbed indicator was let go.
pub(crate) fn thumb_end(surface: &Rc<Surface>, view: &NshView) {
    run(surface, view, shared::thumb_end);
}

/// Draws a scroll view's indicator, over its content (inside its clip),
/// and the refresh spinner; the context is in the view's coordinates. The
/// indicator runs along what the views around `view` leave in sight of it
/// ([`NshView::visible_bounds`]).
pub(crate) fn draw_indicator(cx: &mut DrawCx<'_>, view: &NshView, state: &ViewState) {
    let Some(s) = &state.scroll else { return };
    let size = state.frame.size;
    if let Some((center, progress)) =
        s.spinner(size.width, state.events.contains(EventKind::Refresh))
    {
        draw_spinner(
            cx,
            center.x.0,
            center.y.0,
            progress,
            s.spinner_opacity(),
            s.live.spin,
        );
    }
    if !s.indicator || s.live.alpha <= 0.0 {
        return;
    }
    let Some((rect, _)) = s.thumb_within(size, view.visible_bounds()) else {
        return;
    };
    let (x, y, rw, rh) = (
        rect.origin.x.0,
        rect.origin.y.0,
        rect.size.width.0,
        rect.size.height.0,
    );
    // A knob with a thin border of the opposite tone, as UIKit's default
    // indicator style: the appearance says what the window is, not what
    // the content under the knob is, which may be light in a dark app.
    draw_knob(cx, x, y, rw, rh, s.live.alpha);
}

/// Draws an indicator's knob at `(x, y, w, h)` with `alpha` (0..=1).
pub(crate) fn draw_knob(cx: &DrawCx<'_>, x: f32, y: f32, rw: f32, rh: f32, a: f32) {
    let (knob, border) = if cx.dark {
        (
            Color::rgba(255, 255, 255, (140.0 * a) as u8),
            Color::rgba(0, 0, 0, (70.0 * a) as u8),
        )
    } else {
        (
            Color::rgba(0, 0, 0, (115.0 * a) as u8),
            Color::rgba(255, 255, 255, (110.0 * a) as u8),
        )
    };
    const RIM: f32 = 0.75;
    fill_rounded(
        cx,
        x - RIM,
        y - RIM,
        rw + 2.0 * RIM,
        rh + 2.0 * RIM,
        INDICATOR_THICK.0 / 2.0 + RIM,
        border,
    );
    fill_rounded(cx, x, y, rw, rh, INDICATOR_THICK.0 / 2.0, knob);
}

/// Fills a rounded rectangle with the pass's solid brush.
pub(crate) fn fill_rounded(
    cx: &DrawCx<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    color: Color,
) {
    let rr = D2D1_ROUNDED_RECT {
        rect: rect_f(x, y, w, h),
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: a COM call on the pass's live context and brush.
    unsafe { cx.dc.FillRoundedRectangle(&rr, cx.solid(color)) };
}

/// The activity spinner's spokes ([`shared::spokes`]) at `(x, y)`.
fn draw_spinner(
    cx: &mut DrawCx<'_>,
    x: f32,
    y: f32,
    progress: Percentage,
    opacity: f32,
    spin: Radians,
) {
    let base = if cx.dark { 255.0 } else { 64.0 };
    let world = cx.transform;
    for (angle, fade) in shared::spokes(progress, spin) {
        let m = Mat4::new()
            .translate(x, y)
            .rotate(angle.0.to_degrees())
            .then(&world);
        cx.set_transform(m);
        let gray = base as u8;
        fill_rounded(
            cx,
            -1.25,
            -10.0,
            2.5,
            5.5,
            1.25,
            Color::rgba(gray, gray, gray, (fade * opacity * 255.0) as u8),
        );
    }
    cx.set_transform(world);
}

/// A wheel or touchpad scroll starts on `view` (a touchpad gesture: it
/// ends with [`wheel_settle`]).
pub(crate) fn wheel_begin(surface: &Rc<Surface>, view: &NshView) {
    shared::wheel_begin(&Host::new(surface, view));
}

/// Scrolls `view` by `(dx, dy)` points (positive toward the end). Without
/// [`wheel_begin`] it is a mouse wheel, which settles when idle.
pub(crate) fn wheel(surface: &Rc<Surface>, view: &NshView, dx: f32, dy: f32) {
    run(surface, view, |host| {
        shared::wheel(host, point(Points(dx), Points(dy)));
    });
}

/// A mouse wheel's notch of `(dx, dy)` points (`notches` of them), `line`
/// points a line along each axis: in the view's own lines
/// (`wheelLineHeight`), and gliding on a `smoothWheel` or `wheelMomentum`
/// view unless the system reduces motion. `None` once it glides, else the
/// notch for the platform's own wheel to take.
pub(crate) fn wheel_notch(
    surface: &Rc<Surface>,
    view: &NshView,
    dx: f32,
    dy: f32,
    line: Point<Points>,
    notches: Notches,
) -> Option<(f32, f32)> {
    run(surface, view, |host| {
        let d = shared::wheel_line(host, point(Points(dx), Points(dy)), line);
        if !surface.environment.get().reduce_motion && shared::smooth_wheel(host) {
            shared::wheel_smooth(host, d, notches);
            return None;
        }
        Some((d.x.0, d.y.0))
    })
}

/// A mouse wheel's notch, `(dx, dy)` points: an animated scroll, which
/// later notches retarget.
pub(crate) fn wheel_step(surface: &Rc<Surface>, view: &NshView, dx: f32, dy: f32) {
    run(surface, view, |host| {
        shared::wheel_step(host, point(Points(dx), Points(dy)));
    });
}

/// The touchpad scroll ended, its system glide spent: a snapping view
/// settles on its nearest snap point.
pub(crate) fn wheel_settle(surface: &Rc<Surface>, view: &NshView) {
    run(surface, view, shared::wheel_settle);
}

// The keyboard.

/// What a key scrolls: whether along the horizontal axis, and how.
fn key_move(event: &KeyEvent) -> Option<(bool, KeyMove)> {
    let m = event.modifiers;
    if !event.down || m.alt || m.meta {
        return None;
    }
    // Ctrl+Home / Ctrl+End go to the edges, as in browsers; other Ctrl,
    // Alt and Windows key combinations are shortcuts (Alt+Left goes back).
    shared::vk_key_move(event.vk, m.shift, m.ctrl)
}

/// Scrolls the scroll views around `target` (animated) so that it shows,
/// as iOS and Android do for the focused field: text inputs call it when
/// they get the focus.
pub(crate) fn reveal(surface: &Rc<Surface>, target: &NshView) {
    let Some(bounds) = target.to_root().and_then(|m| {
        let s = target.state();
        m.bounds(0.0, 0.0, s.frame.size.width.0, s.frame.size.height.0)
    }) else {
        return;
    };
    // Content moved by the scroll views inside, which bounds measured now
    // do not show yet.
    let (mut moved_x, mut moved_y) = (0.0, 0.0);
    let mut current = target.parent_view();
    while let Some(view) = current {
        current = view.parent_view();
        if view.kind() != ViewKind::Scroll {
            continue;
        }
        let Some((ox, oy)) = view.to_root().and_then(|m| m.map(0.0, 0.0)) else {
            continue;
        };
        let Some(horizontal) = view.state().scroll.as_ref().map(|s| s.horizontal) else {
            continue;
        };
        let (start, len) = if horizontal {
            (bounds.0 - ox - moved_x, bounds.2)
        } else {
            (bounds.1 - oy - moved_y, bounds.3)
        };
        let moved = run(surface, &view, |host| {
            shared::reveal(host, Points(start), Points(len)).0
        });
        if horizontal {
            moved_x += moved;
        } else {
            moved_y += moved;
        }
    }
}

/// Keyboard scrolling (arrows by a line, Page Up / Page Down and Space /
/// Shift+Space by a page, Home / End to the edges) of the innermost
/// scroll view around the focused view, or under `(x, y)` (in the window
/// the key came to, as the pointer's input; its middle when the pointer
/// is outside it) that can move that way. Fields keep their keys, also
/// those they do not use: Down in a one-line field is no scroll. True
/// when handled.
pub(crate) fn key(surface: &Rc<Surface>, event: &KeyEvent, x: f32, y: f32) -> bool {
    let Some((horizontal, m)) = key_move(event) else {
        return false;
    };
    // The root of the window the key came to, as for the pointer's input:
    // in a window of the app's own (`<Window>`, the main one included) a
    // pick from the surface's root stops at the window's node.
    let root = surface.input_root();
    if crate::text_input::focused_in(surface, root.id()).is_some() {
        return false;
    }
    let sign = m.sign();
    let target = crate::keyboard::focused_in(surface, root.id())
        .filter(|v| crate::navigation::in_focus_scope(surface, v))
        .and_then(|v| key_scroll_view(&v, horizontal, sign))
        .or_else(|| {
            let (w, h) = {
                let size = root.state().frame.size;
                (size.width.0, size.height.0)
            };
            let (x, y) = if x >= 0.0 && y >= 0.0 && x < w && y < h {
                (x, y)
            } else {
                (w / 2.0, h / 2.0)
            };
            crate::input::pick_view(&root, x, y).and_then(|v| key_scroll_view(&v, horizontal, sign))
        });
    let Some(view) = target else {
        return false;
    };
    // Left and Right follow what they show in a right-to-left list.
    run(surface, &view, |host| {
        shared::desktop_key_scroll(host, m, horizontal);
    });
    true
}

/// The innermost scroll view from `view` outwards that a key moving
/// towards `sign` along an axis can move; for vertical keys one along
/// that axis first, then a horizontal one (as vertical wheels move those).
fn key_scroll_view(view: &NshView, horizontal: bool, sign: f32) -> Option<NshView> {
    nsh_core::input::key_scroll_target(
        std::iter::successors(Some(view.clone()), NshView::parent_view),
        horizontal,
        |v| v.state().scroll.as_ref().map(|s| s.horizontal),
        |v| {
            if v.kind() != ViewKind::Scroll {
                return false;
            }
            let (dx, dy) = if horizontal {
                // can_scroll mirrors horizontal deltas; keys are mirrored
                // in `key`, so undo it here.
                let mirrored = v.state().scroll.as_ref().is_some_and(|s| s.mirrored);
                (if mirrored { -sign } else { sign }, 0.0)
            } else {
                (0.0, sign)
            };
            can_scroll(v, dx, dy)
        },
        listens_to_scroll_intent,
    )
}

pub(crate) fn listens_to_scroll_intent(view: &NshView) -> bool {
    let state = view.state();
    state.events.contains(EventKind::ScrollIntent)
        && state.scroll.as_ref().is_some_and(|s| s.behavior.enabled)
}

#[cfg(test)]
mod tests {
    use nsh_core::{Bounds, Point, PointerEvents, Points, Size, scroll::KEY_LINE};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        VK_DOWN, VK_END, VK_HOME, VK_LEFT, VK_NEXT, VK_SPACE, VK_UP,
    };

    use super::*;
    use crate::input::Modifiers;

    fn scroll_view(w: f32, h: f32, content: (f32, f32), horizontal: bool) -> NshView {
        let view = NshView::new(2, ViewKind::Scroll);
        {
            let mut state = view.state_mut();
            state.frame = Bounds {
                origin: Point {
                    x: Points(0.0),
                    y: Points(0.0),
                },
                size: Size {
                    width: Points(w),
                    height: Points(h),
                },
            };
            let s = state.scroll.as_mut().unwrap();
            s.content = nsh_core::geometry::size(Points(content.0), Points(content.1));
            s.horizontal = horizontal;
        }
        view
    }

    #[test]
    fn fade_stops_run_from_each_edge_opacity_to_full_over_its_length() {
        let edge = |length: f32, strength: f32| EdgeFade {
            length: Points(length),
            strength,
        };
        assert_eq!(fade_stops(edge(0.0, 0.0), edge(0.0, 0.0), 100.0), None);
        // Grown in at the start only: the end stays opaque.
        assert_eq!(
            fade_stops(edge(20.0, 0.5), edge(10.0, 0.0), 100.0),
            Some([(0.5, 0.0), (1.0, 0.2), (1.0, 0.9), (1.0, 1.0)])
        );
        assert_eq!(
            fade_stops(edge(20.0, 1.0), edge(10.0, 1.0), 100.0),
            Some([(0.0, 0.0), (1.0, 0.2), (1.0, 0.9), (0.0, 1.0)])
        );
        assert_eq!(fade_stops(edge(20.0, 1.0), edge(0.0, 0.0), 0.0), None);
    }

    #[test]
    fn the_content_fade_follows_the_offset_along_the_axis() {
        let view = scroll_view(200.0, 100.0, (200.0, 300.0), false);
        assert_eq!(content_fade(&view.state()), None, "no fade set");
        view.state_mut()
            .scroll
            .as_mut()
            .unwrap()
            .behavior
            .fading_edge = nsh_core::FadingEdge::both(Points(20.0));
        // At the top: only the bottom fades, over the view's height.
        let fade = content_fade(&view.state()).unwrap();
        assert!(!fade.horizontal);
        assert_eq!(fade.length, 100.0);
        assert_eq!(fade.stops, [(1.0, 0.0), (1.0, 0.2), (1.0, 0.8), (0.0, 1.0)]);
        // Half the length down: the top fade is half grown in.
        view.state_mut().scroll.as_mut().unwrap().y = Points(10.0);
        assert_eq!(content_fade(&view.state()).unwrap().stops[0], (0.5, 0.0));
        // At the end: only the top fades.
        view.state_mut().scroll.as_mut().unwrap().y = Points(200.0);
        let stops = content_fade(&view.state()).unwrap().stops;
        assert_eq!((stops[0], stops[3]), ((0.0, 0.0), (1.0, 1.0)));

        // A row fades along its width; content that fits does not fade.
        let row = scroll_view(100.0, 40.0, (400.0, 40.0), true);
        row.state_mut()
            .scroll
            .as_mut()
            .unwrap()
            .behavior
            .fading_edge = nsh_core::FadingEdge {
            start: Points(0.0),
            end: Points(30.0),
        };
        let fade = content_fade(&row.state()).unwrap();
        assert!(fade.horizontal);
        assert_eq!(fade.stops[2], (1.0, 0.7));
        row.state_mut().scroll.as_mut().unwrap().content =
            nsh_core::geometry::size(Points(80.0), Points(40.0));
        assert_eq!(content_fade(&row.state()), None);
    }

    #[test]
    fn horizontal_fading_edges_follow_the_mirroring() {
        let assert_stops = |got: Option<ContentFade>, want: [(f32, f32); 4]| {
            let fade = got.expect("a fade");
            assert!(fade.horizontal);
            assert_eq!(fade.length, 200.0);
            for (g, w) in fade.stops.iter().zip(want.iter()) {
                assert!(
                    (g.0 - w.0).abs() < 1e-5 && (g.1 - w.1).abs() < 1e-5,
                    "{:?} != {want:?}",
                    fade.stops
                );
            }
        };

        let row = scroll_view(200.0, 50.0, (400.0, 50.0), true);
        row.state_mut()
            .scroll
            .as_mut()
            .unwrap()
            .behavior
            .fading_edge = nsh_core::FadingEdge {
            start: Points(10.0),
            end: Points(40.0),
        };

        // LTR: offset 0 is at the left, so only the right edge fades.
        assert_stops(
            content_fade(&row.state()),
            [(1.0, 0.0), (1.0, 0.05), (1.0, 0.8), (0.0, 1.0)],
        );
        row.state_mut().scroll.as_mut().unwrap().x = Points(5.0);
        assert_stops(
            content_fade(&row.state()),
            [(0.5, 0.0), (1.0, 0.05), (1.0, 0.8), (0.0, 1.0)],
        );
        row.state_mut().scroll.as_mut().unwrap().x = Points(200.0);
        assert_stops(
            content_fade(&row.state()),
            [(0.0, 0.0), (1.0, 0.05), (1.0, 0.8), (1.0, 1.0)],
        );

        // Mirrored (RTL): offset 0 starts at the right, so content overflows
        // past the left edge (`start`) and nothing lies past the right (`end`).
        {
            let mut state = row.state_mut();
            let s = state.scroll.as_mut().unwrap();
            s.mirrored = true;
            s.x = Points(0.0);
        }
        assert_stops(
            content_fade(&row.state()),
            [(0.0, 0.0), (1.0, 0.05), (1.0, 0.8), (1.0, 1.0)],
        );
        // Scrolled 20 pt toward the left: 180 pt past the left, 20 pt past the
        // right (half of the 40 pt right fade).
        row.state_mut().scroll.as_mut().unwrap().x = Points(20.0);
        assert_stops(
            content_fade(&row.state()),
            [(0.0, 0.0), (1.0, 0.05), (1.0, 0.8), (0.5, 1.0)],
        );
        // Near the end (5 pt left to scroll): half of the 10 pt left fade,
        // full right fade.
        row.state_mut().scroll.as_mut().unwrap().x = Points(195.0);
        assert_stops(
            content_fade(&row.state()),
            [(0.5, 0.0), (1.0, 0.05), (1.0, 0.8), (0.0, 1.0)],
        );
        // At the end: only the right edge fades.
        row.state_mut().scroll.as_mut().unwrap().x = Points(200.0);
        assert_stops(
            content_fade(&row.state()),
            [(1.0, 0.0), (1.0, 0.05), (1.0, 0.8), (0.0, 1.0)],
        );
        // Overscrolling past either edge clamps to that edge's fade.
        row.state_mut().scroll.as_mut().unwrap().x = Points(-15.0);
        assert_stops(
            content_fade(&row.state()),
            [(0.0, 0.0), (1.0, 0.05), (1.0, 0.8), (1.0, 1.0)],
        );
        row.state_mut().scroll.as_mut().unwrap().x = Points(215.0);
        assert_stops(
            content_fade(&row.state()),
            [(1.0, 0.0), (1.0, 0.05), (1.0, 0.8), (0.0, 1.0)],
        );

        // Edge lengths larger than half the viewport clamp so stops stay ordered.
        {
            let mut state = row.state_mut();
            let s = state.scroll.as_mut().unwrap();
            s.behavior.fading_edge = nsh_core::FadingEdge::both(Points(150.0));
            s.x = Points(100.0);
        }
        assert_stops(
            content_fade(&row.state()),
            [(0.0, 0.0), (1.0, 0.5), (1.0, 0.5), (0.0, 1.0)],
        );

        // Content that fits does not fade when mirrored either.
        {
            let mut state = row.state_mut();
            let s = state.scroll.as_mut().unwrap();
            s.content = nsh_core::geometry::size(Points(150.0), Points(50.0));
            s.x = Points(0.0);
        }
        assert_eq!(content_fade(&row.state()), None);

        // Vertical views ignore `mirrored`.
        let col = scroll_view(50.0, 100.0, (50.0, 300.0), false);
        {
            let mut state = col.state_mut();
            let s = state.scroll.as_mut().unwrap();
            s.mirrored = true;
            s.behavior.fading_edge = nsh_core::FadingEdge::both(Points(20.0));
        }
        let fade = content_fade(&col.state()).unwrap();
        assert!(!fade.horizontal);
        assert_eq!(fade.stops, [(1.0, 0.0), (1.0, 0.2), (1.0, 0.8), (0.0, 1.0)]);
    }

    #[test]
    fn only_cells_pinned_to_the_viewport_are_left_unfaded() {
        let view = scroll_view(200.0, 100.0, (200.0, 300.0), false);
        let cell = |id, pinned| {
            let mut c = StickyCell::default();
            c.cell = id;
            c.pinned = pinned;
            c
        };
        view.state_mut().scroll.as_mut().unwrap().sticky = vec![cell(4, false), cell(6, true)];
        assert!(
            !pinned_to_viewport(&view.state(), 4),
            "a sticky header is content"
        );
        assert!(pinned_to_viewport(&view.state(), 6), "the built-in bar");
        assert!(!pinned_to_viewport(&view.state(), 8));
    }

    #[test]
    fn can_scroll_follows_edges_and_mirroring() {
        let view = scroll_view(300.0, 400.0, (300.0, 1000.0), false);
        view.state_mut().scroll.as_mut().unwrap().behavior.enabled = true;
        assert!(can_scroll(&view, 0.0, 10.0));
        assert!(!can_scroll(&view, 0.0, -10.0));
        view.state_mut().scroll.as_mut().unwrap().y = Points(600.0);
        assert!(!can_scroll(&view, 0.0, 10.0));
        view.state_mut().scroll.as_mut().unwrap().behavior.enabled = false;
        assert!(!can_scroll(&view, 0.0, -10.0));

        let row = scroll_view(300.0, 100.0, (1000.0, 100.0), true);
        {
            let mut state = row.state_mut();
            let s = state.scroll.as_mut().unwrap();
            s.behavior.enabled = true;
            s.mirrored = true;
        }
        // Right to left: content past the start is on the left.
        assert!(can_scroll(&row, -10.0, 0.0));
        assert!(!can_scroll(&row, 10.0, 0.0));
        // Vertical wheels move horizontal lists, unmirrored.
        assert!(can_scroll(&row, 0.0, 10.0));
        assert_eq!(key_scroll_view(&row, true, -1.0), None);
        assert_eq!(key_scroll_view(&row, true, 1.0), Some(row.clone()));
    }

    fn key(vk: u16, modifiers: Modifiers) -> KeyEvent {
        KeyEvent {
            vk,
            down: true,
            repeat: false,
            modifiers,
            scan: 0,
            extended: false,
            sys: false,
            translated: false,
            time: None,
        }
    }

    #[test]
    fn scroll_keys() {
        let none = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..none
        };
        let alt = Modifiers { alt: true, ..none };
        assert_eq!(
            key_move(&key(VK_DOWN.0, none)),
            Some((false, KeyMove::Points(KEY_LINE)))
        );
        assert_eq!(
            key_move(&key(VK_LEFT.0, none)),
            Some((true, KeyMove::Points(-KEY_LINE)))
        );
        assert_eq!(
            key_move(&key(VK_SPACE.0, shift)),
            Some((false, KeyMove::Pages(-1.0)))
        );
        assert_eq!(
            key_move(&key(VK_NEXT.0, none)),
            Some((false, KeyMove::Pages(1.0)))
        );
        assert_eq!(key_move(&key(VK_END.0, none)), Some((false, KeyMove::End)));
        assert_eq!(key_move(&key(VK_LEFT.0, alt)), None);
        assert_eq!(key_move(&key(b'A' as u16, none)), None);
        let ctrl = Modifiers { ctrl: true, ..none };
        assert_eq!(
            key_move(&key(VK_HOME.0, ctrl)),
            Some((false, KeyMove::Start))
        );
        assert_eq!(key_move(&key(VK_DOWN.0, ctrl)), None);
        let up = KeyEvent {
            down: false,
            ..key(VK_DOWN.0, none)
        };
        assert_eq!(key_move(&up), None);
    }

    #[test]
    fn pick_finds_scrolled_children() {
        let root = NshView::new(0, ViewKind::View);
        root.state_mut().frame = Bounds {
            origin: Point {
                x: Points(0.0),
                y: Points(0.0),
            },
            size: Size {
                width: Points(300.0),
                height: Points(400.0),
            },
        };
        let scroll = scroll_view(300.0, 400.0, (300.0, 1000.0), false);
        scroll.insert_before(&root, None);
        let cell = NshView::new(4, ViewKind::View);
        cell.state_mut().frame = Bounds {
            origin: Point {
                x: Points(0.0),
                y: Points(500.0),
            },
            size: Size {
                width: Points(300.0),
                height: Points(50.0),
            },
        };
        cell.insert_before(&scroll, None);
        assert_eq!(
            crate::input::pick_view(&root, 10.0, 10.0),
            Some(scroll.clone())
        );
        scroll.state_mut().scroll.as_mut().unwrap().y = Points(480.0);
        assert_eq!(
            crate::input::pick_view(&root, 10.0, 30.0),
            Some(cell.clone())
        );
    }

    fn settle_key_scroll(surface: &Rc<Surface>, view: &NshView) -> Points {
        let end = surface.clock() * 1000.0 + 10_000.0;
        let _ = shared::frame(&Host::new(surface, view), end);
        view.state().scroll.as_ref().unwrap().y
    }

    #[test]
    fn key_scroll_penetrates_box_none_and_none_overlays() {
        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = Bounds {
            origin: Point {
                x: Points(0.0),
                y: Points(0.0),
            },
            size: Size {
                width: Points(300.0),
                height: Points(400.0),
            },
        };
        let scroll = scroll_view(300.0, 400.0, (300.0, 1000.0), false);
        scroll.state_mut().scroll.as_mut().unwrap().behavior.enabled = true;
        scroll.insert_before(&surface.root, None);

        let box_none = NshView::new(4, ViewKind::View);
        {
            let mut s = box_none.state_mut();
            s.frame = surface.root.state().frame;
            s.props.pointer_events = PointerEvents::BoxNone;
        }
        box_none.insert_before(&surface.root, None);

        let none_overlay = NshView::new(6, ViewKind::View);
        {
            let mut s = none_overlay.state_mut();
            s.frame = surface.root.state().frame;
            s.props.pointer_events = PointerEvents::None;
        }
        none_overlay.insert_before(&surface.root, None);

        let none = Modifiers::default();
        assert!(super::key(&surface, &key(VK_DOWN.0, none), 150.0, 200.0));
        assert_eq!(settle_key_scroll(&surface, &scroll), KEY_LINE);

        assert!(super::key(&surface, &key(VK_UP.0, none), 150.0, 200.0));
        assert_eq!(settle_key_scroll(&surface, &scroll), Points(0.0));
    }

    #[test]
    fn key_scroll_prefers_focused_descendant_over_pointer_position() {
        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = Bounds {
            origin: Point {
                x: Points(0.0),
                y: Points(0.0),
            },
            size: Size {
                width: Points(600.0),
                height: Points(400.0),
            },
        };

        let left_scroll = NshView::new(2, ViewKind::Scroll);
        {
            let mut s = left_scroll.state_mut();
            s.frame = Bounds {
                origin: Point {
                    x: Points(0.0),
                    y: Points(0.0),
                },
                size: Size {
                    width: Points(200.0),
                    height: Points(400.0),
                },
            };
            let sc = s.scroll.as_mut().unwrap();
            sc.content = nsh_core::geometry::size(Points(200.0), Points(1000.0));
            sc.behavior.enabled = true;
        }
        left_scroll.insert_before(&surface.root, None);

        let right_scroll = NshView::new(4, ViewKind::Scroll);
        {
            let mut s = right_scroll.state_mut();
            s.frame = Bounds {
                origin: Point {
                    x: Points(200.0),
                    y: Points(0.0),
                },
                size: Size {
                    width: Points(400.0),
                    height: Points(400.0),
                },
            };
            let sc = s.scroll.as_mut().unwrap();
            sc.content = nsh_core::geometry::size(Points(400.0), Points(1000.0));
            sc.behavior.enabled = true;
            sc.y = Points(200.0);
        }
        right_scroll.insert_before(&surface.root, None);

        let focused = NshView::new(6, ViewKind::View);
        {
            let mut s = focused.state_mut();
            s.frame = Bounds {
                origin: Point {
                    x: Points(20.0),
                    y: Points(250.0),
                },
                size: Size {
                    width: Points(100.0),
                    height: Points(30.0),
                },
            };
            s.props.focusable = Some(true);
        }
        focused.insert_before(&right_scroll, None);

        assert!(crate::keyboard::focus_control(&surface, &focused));
        assert_eq!(
            crate::keyboard::focused_in(&surface, surface.root.id()),
            Some(focused)
        );

        let none = Modifiers::default();
        assert!(super::key(&surface, &key(VK_DOWN.0, none), 50.0, 50.0));
        assert_eq!(
            settle_key_scroll(&surface, &right_scroll),
            Points(200.0 + KEY_LINE.0)
        );
        assert_eq!(settle_key_scroll(&surface, &left_scroll), Points(0.0));

        assert!(super::key(&surface, &key(VK_UP.0, none), 50.0, 50.0));
        assert_eq!(settle_key_scroll(&surface, &right_scroll), Points(200.0));
        assert_eq!(settle_key_scroll(&surface, &left_scroll), Points(0.0));
    }

    #[test]
    fn key_scroll_ignores_focused_descendant_behind_modal() {
        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = Bounds {
            origin: Point {
                x: Points(0.0),
                y: Points(0.0),
            },
            size: Size {
                width: Points(300.0),
                height: Points(400.0),
            },
        };

        let bg_scroll = scroll_view(300.0, 400.0, (300.0, 1000.0), false);
        {
            let mut s = bg_scroll.state_mut();
            let sc = s.scroll.as_mut().unwrap();
            sc.behavior.enabled = true;
            sc.y = Points(200.0);
        }
        bg_scroll.insert_before(&surface.root, None);

        let focused = NshView::new(4, ViewKind::View);
        {
            let mut s = focused.state_mut();
            s.frame = Bounds {
                origin: Point {
                    x: Points(20.0),
                    y: Points(250.0),
                },
                size: Size {
                    width: Points(100.0),
                    height: Points(30.0),
                },
            };
            s.props.focusable = Some(true);
        }
        focused.insert_before(&bg_scroll, None);

        let modal = NshView::new(6, ViewKind::Modal);
        modal.state_mut().frame = surface.root.state().frame;
        modal.insert_before(&surface.root, None);
        crate::navigation::present(&surface, &modal);

        assert!(crate::keyboard::focus_control(&surface, &focused));
        assert_eq!(
            crate::keyboard::focused_in(&surface, surface.root.id()),
            Some(focused)
        );

        let none = Modifiers::default();
        assert!(!super::key(&surface, &key(VK_DOWN.0, none), 150.0, 200.0));
        assert_eq!(settle_key_scroll(&surface, &bg_scroll), Points(200.0));
    }
}
