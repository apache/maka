//! Scroll views: the GTK side of [`nsh_core::scroll`], which holds
//! their offsets, wheel / touchpad / touch / keyboard scrolling with
//! momentum, snapping, zooming, the core's scroll requests and scroll
//! events.
//!
//! [`NshView`]'s `size_allocate` places the children by the offset and,
//! in a zoomable view, scales them by the zoom. Every change of the offset
//! or zoom reaches [`Host::moved`], which re-places the children, pins the
//! sticky cells and feeds the native scroll value in the same frame.
//! Reports are coalesced to one per frame by the view's frame callback on
//! its surface ([`Surface::add_frame_callback`]), which also runs glides,
//! animated scrolls, the indicator's fade and the refresh spinner, stops
//! when none of them is left, and tells when the motion next ends
//! ([`shared::deadline`]), so a scroll ends and reports it on time while
//! the window draws no frames.
//!
//! Here are what GTK does: drawing the indicator and the refresh spinner,
//! the sticky cells' widgets, the keys the window gets, and finding the
//! scroll view a key or a focused widget moves. Mirrored (right to left)
//! horizontal lists keep their offsets left to right: `size_allocate`
//! places each child at the mirror image of its frame.

use std::rc::Rc;

use gtk4::{self as gtk, gdk, glib, graphene, gsk, prelude::*};
use nsh_core::{
    Command, EventKind, EventPayload, NodeId, Point, Points, ScrollBehavior, Size, StickyCell,
    ViewKind,
    geometry::{Percentage, Radians, point},
    scroll::{
        self as shared, EdgeFade, INDICATOR_THICK, KeyMove, ScrollHost, ScrollState,
        wheel_glide::Notches,
    },
};
use rustc_hash::FxHashSet;

use crate::{
    surface::{Next, Surface},
    view::{NshView, ViewState},
};

/// A scroll view and its surface, as [`nsh_core::scroll`] drives them.
struct Host<'a> {
    surface: &'a Rc<Surface>,
    view: &'a NshView,
}

impl<'a> Host<'a> {
    fn new(surface: &'a Rc<Surface>, view: &'a NshView) -> Self {
        Self { surface, view }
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
        glib::monotonic_time() as f64 / 1000.0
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

    fn report_zoom(&self, scale: f32) {
        let id = self.view.id();
        self.surface.control(|c| c.zoom(id, scale));
    }

    fn key_scrolled(&self, key_move: KeyMove) {
        let id = self.view.id();
        self.surface.control(|c| c.key_scrolled(id, key_move));
    }

    fn moved(&self, offset: Point<Points>) {
        self.view.invalidate_culled();
        self.view.queue_allocate();
        self.view.queue_draw();
        pin_sticky(self.surface, self.view);
        pin_descendant_bars(self.surface, self.view);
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
        self.view.invalidate_culled();
        self.view.queue_allocate();
        self.view.queue_draw();
        pin_sticky(self.surface, self.view);
        pin_descendant_bars(self.surface, self.view);
    }

    fn redraw(&self) {
        self.view.queue_draw();
    }

    fn attached(&self) -> bool {
        // Unmapped, nothing shows its moves: each is reported at once
        // rather than with a frame.
        self.view.is_mapped()
    }

    fn start_ticking(&self) {
        // Weak: a deleted view's callback does not keep it.
        let view = self.view.downgrade();
        self.surface.add_frame_callback(move |surface, now| {
            let Some(view) = view.upgrade() else {
                return Next::Done;
            };
            let host = Host::new(surface, &view);
            // The frame clock's time, in ms as `Host::now`'s.
            let now = now * 1000.0;
            if !shared::frame(&host, now) {
                return Next::Done;
            }
            // Only the indicator's fade or the spinner left: they only draw.
            shared::deadline(&host, now).map_or(Next::Frame, |ms| Next::At(ms / 1000.0))
        });
    }

    fn wake_after(&self, ms: u64) -> bool {
        let weak = Rc::downgrade(self.surface);
        let view = self.view.downgrade();
        glib::timeout_add_local_once(std::time::Duration::from_millis(ms), move || {
            if let (Some(surface), Some(view)) = (weak.upgrade(), view.upgrade()) {
                shared::hold_ended(&Host::new(&surface, &view));
            }
        });
        true
    }

    fn settled(&self) {
        let id = self.view.id();
        if self.surface.anim.borrow_mut().scroll_ended(id) {
            self.surface.ensure_ticking();
        }
    }

    fn dark(&self) -> bool {
        crate::system::dark(self.surface)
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
        if let Some(cell) = mounter.views.get(&id) {
            f(cell);
        }
        return;
    }
    // While a batch is applied: look among the children, then deeper (the
    // cells of a list in the scroll view's viewport are in the list).
    let mut views = view.child_views();
    if let Some(cell) = views.iter().find(|c| c.id() == id) {
        f(cell);
        return;
    }
    while let Some(v) = views.pop() {
        if v.id() == id {
            f(&v);
            return;
        }
        views.extend(v.child_views());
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
    let mut child = view.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        let Ok(view) = widget.downcast::<NshView>() else {
            continue;
        };
        let nested = view.scroll_count();
        if nested == 0 {
            continue;
        }
        let itself = u32::from(view.state().scroll.is_some());
        if itself != 0 {
            f(&view);
        }
        if nested > itself {
            visit_nested_scrolls(&view, f);
        }
    }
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
            .and_then(|m| m.views.get(&id).cloned());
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
    let cells = {
        let state = view.state();
        let Some(s) = &state.scroll else { return };
        if s.sticky.is_empty() {
            return;
        }
        let sticky_set = (s.sticky.len() > 8).then(|| {
            s.sticky
                .iter()
                .map(|c| c.cell)
                .collect::<FxHashSet<NodeId>>()
        });
        let is_sticky = |w: &gtk::Widget| {
            w.downcast_ref::<NshView>().is_some_and(|v| {
                let id = v.id();
                match &sticky_set {
                    Some(set) => set.contains(&id),
                    None => s.sticky.iter().any(|c| c.cell == id),
                }
            })
        };
        // Reorder only when a non-sticky child follows a sticky cell.
        let mut cells = Vec::new();
        let mut needs_reorder = false;
        let mut child = view.first_child();
        while let Some(w) = child {
            child = w.next_sibling();
            if is_sticky(&w) {
                cells.push(w);
            } else if !cells.is_empty() {
                needs_reorder = true;
            }
        }
        if !needs_reorder {
            return;
        }
        cells
    };
    for cell in cells {
        cell.insert_before(view, None::<&gtk::Widget>);
    }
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
    shared::config(
        &Host::new(surface, view),
        horizontal,
        indicator,
        replaced,
        mirrored,
    );
}

/// `ScrollContent`.
pub(crate) fn content(surface: &Rc<Surface>, view: &NshView, size: Size<Points>) {
    shared::content(&Host::new(surface, view), size);
}

/// The scroll view's frame changed size (nothing for other views).
pub(crate) fn resized(surface: &Rc<Surface>, view: &NshView) {
    shared::resized(&Host::new(surface, view));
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
    shared::behavior(&Host::new(surface, view), behavior);
    // The fade is drawn from the behavior alone: the shared logic has
    // nothing to move or lay out for it, so it is redrawn here.
    if fade.is_some_and(|f| f != behavior.fading_edge) {
        view.queue_draw();
    }
}

/// `Refreshing`.
pub(crate) fn refreshing(surface: &Rc<Surface>, view: &NshView, refreshing: bool) {
    shared::refreshing(&Host::new(surface, view), refreshing);
}

/// `scrollTo`, `scrollToEnd` and `zoomTo`.
pub(crate) fn command(surface: &Rc<Surface>, view: &NshView, command: &Command) {
    shared::command(&Host::new(surface, view), command);
}

// Input.

/// Whether a pinch over `view` zooms it: a scroll view the app lets zoom.
pub(crate) fn pinches(view: &NshView) -> bool {
    view.state()
        .scroll
        .as_ref()
        .is_some_and(|s| s.zooms() && s.behavior.pinch)
}

/// A pinch (two fingers, a touchpad's or Ctrl + wheel's) over `view`
/// ([`pinches`]) began: what moves stops.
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
    shared::pinch_end(&Host::new(surface, view), point(Points(x), Points(y)));
}

/// The scroll view left the tree: cancels an active drag, thumb, wheel or
/// pinch without firing release actions, clamping rubber-banded zoom and
/// offset back to rest limits.
pub(crate) fn cancel_input(surface: &Rc<Surface>, view: &NshView) {
    shared::cancel_input(&Host::new(surface, view));
}

/// A touchscreen drag on `view` began (the mouse never drags content).
pub(crate) fn drag_begin(surface: &Rc<Surface>, view: &NshView) {
    shared::drag_begin(&Host::new(surface, view));
}

/// The drag moved by `(dx, dy)` points since it began.
pub(crate) fn drag_move(surface: &Rc<Surface>, view: &NshView, dx: f32, dy: f32) {
    shared::drag_to(&Host::new(surface, view), point(Points(dx), Points(dy)));
}

/// The drag ended at velocity `(vx, vy)` points per second.
pub(crate) fn drag_end(surface: &Rc<Surface>, view: &NshView, vx: f32, vy: f32) {
    shared::drag_end(&Host::new(surface, view), vx, vy);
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
    shared::thumb_end(&Host::new(surface, view));
}

/// Gradient stops of an edge fade: `(opacity, position)` pairs ([`fade_stops`]).
pub(crate) type FadeStops = [(f32, f32); 4];

/// A content fade: whether it runs horizontally, its length and its stops.
pub(crate) type ContentFade = (bool, f32, FadeStops);

/// The `(opacity, position)` stops of the mask that fades a scroll view's
/// content at the ends of its axis (`fadingEdgeLength`), as it is
/// scrolled now, with the axis (`true` along x) and the viewport's length
/// along it: positions run over the viewport from the view's own edges
/// (not the content inset). A mirrored view's offset counts from the right:
/// what lies past its left edge is the content past its far end. `None` when
/// neither end fades, so nothing is pushed.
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
    Some((
        s.horizontal,
        viewport.0,
        fade_stops(start, end, viewport.0)?,
    ))
}

/// The mask's `(opacity, position)` stops over a viewport `viewport` long:
/// the edge's opacity at each end, full opacity `length` points in. `None`
/// when neither end shows a fade.
pub(crate) fn fade_stops(start: EdgeFade, end: EdgeFade, viewport: f32) -> Option<FadeStops> {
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
/// The fade leaves it alone, as it does the indicator.
pub(crate) fn pinned_to_viewport(state: &ViewState, child: NodeId) -> bool {
    state
        .scroll
        .as_ref()
        .is_some_and(|s| s.sticky.iter().any(|c| c.pinned && c.cell == child))
}

/// Masks what follows with `fade` ([`content_fade`]) over a view `size`
/// large, until the matching pop.
pub(crate) fn push_fade(
    snapshot: &gtk::Snapshot,
    (horizontal, length, stops): ContentFade,
    size: (f32, f32),
) {
    let end = if horizontal {
        graphene::Point::new(length, 0.0)
    } else {
        graphene::Point::new(0.0, length)
    };
    let stops =
        stops.map(|(opacity, at)| gsk::ColorStop::new(at, gdk::RGBA::new(0.0, 0.0, 0.0, opacity)));
    snapshot.push_mask(gsk::MaskMode::Alpha);
    snapshot.append_linear_gradient(
        &graphene::Rect::new(0.0, 0.0, size.0, size.1),
        &graphene::Point::new(0.0, 0.0),
        &end,
        &stops,
    );
    snapshot.pop();
}

/// Draws a scroll view's indicator, over its content (inside its clip),
/// and the refresh spinner. The indicator runs along what the views
/// around `view` leave in sight of it ([`NshView::visible_bounds`]).
pub(crate) fn draw_indicator(snapshot: &gtk::Snapshot, view: &NshView, state: &ViewState) {
    let Some(s) = &state.scroll else { return };
    let size = state.frame.size;
    if let Some((center, progress)) =
        s.spinner(size.width, state.events.contains(EventKind::Refresh))
    {
        draw_spinner(
            snapshot,
            center.x.0,
            center.y.0,
            progress,
            s.spinner_opacity(),
            s.live.spin,
            s.live.dark,
        );
    }
    if !s.indicator || s.live.alpha <= 0.0 {
        return;
    }
    let Some((thumb, _)) = s.thumb_within(size, view.visible_bounds()) else {
        return;
    };
    let rect = graphene::Rect::new(
        thumb.origin.x.0,
        thumb.origin.y.0,
        thumb.size.width.0,
        thumb.size.height.0,
    );
    let color = if s.live.dark {
        gdk::RGBA::new(1.0, 1.0, 1.0, 0.55 * s.live.alpha)
    } else {
        gdk::RGBA::new(0.0, 0.0, 0.0, 0.45 * s.live.alpha)
    };
    snapshot.push_rounded_clip(&crate::view::rounded(rect, [INDICATOR_THICK.0 / 2.0; 4]));
    snapshot.append_color(&color, &rect);
    snapshot.pop();
}

/// The activity spinner's spokes ([`shared::spokes`]) at `(cx, cy)`.
fn draw_spinner(
    snapshot: &gtk::Snapshot,
    cx: f32,
    cy: f32,
    progress: Percentage,
    opacity: f32,
    spin: Radians,
    dark: bool,
) {
    let base = if dark { 1.0 } else { 0.25 };
    for (angle, fade) in shared::spokes(progress, spin) {
        snapshot.save();
        snapshot.translate(&graphene::Point::new(cx, cy));
        snapshot.rotate(angle.0.to_degrees());
        let rect = graphene::Rect::new(-1.25, -10.0, 2.5, 5.5);
        snapshot.push_rounded_clip(&crate::view::rounded(rect, [1.25; 4]));
        snapshot.append_color(&gdk::RGBA::new(base, base, base, fade * opacity), &rect);
        snapshot.pop();
        snapshot.restore();
    }
}

/// A wheel or touchpad scroll gesture over `view` began.
pub(crate) fn wheel_begin(surface: &Rc<Surface>, view: &NshView) {
    shared::wheel_begin(&Host::new(surface, view));
}

/// Fingers came to rest on the touchpad: a glide of `view` stops where it
/// is. Whether it glided.
pub(crate) fn catch(surface: &Rc<Surface>, view: &NshView) -> bool {
    shared::catch(&Host::new(surface, view))
}

/// A wheel or touchpad scroll by `(dx, dy)` points (positive: content
/// moves up / left, as GTK reports wheel deltas). Without [`wheel_begin`]
/// it is a mouse wheel, which settles when idle.
pub(crate) fn wheel(surface: &Rc<Surface>, view: &NshView, dx: f32, dy: f32) {
    shared::wheel(&Host::new(surface, view), point(Points(dx), Points(dy)));
}

/// A mouse wheel's notch of `(dx, dy)` points (`notches` of them, or a part
/// of one), `line` points a line along each axis: in the view's own lines
/// (`wheelLineHeight`), gliding on a `smoothWheel` or `wheelMomentum` view
/// or on discrete whole-notch steps unless the system reduces motion (while
/// fractional high-resolution deltas stay direct).
/// `None` once it glides, else the notch for the platform's own wheel to
/// take.
pub(crate) fn wheel_notch(
    surface: &Rc<Surface>,
    view: &NshView,
    dx: f32,
    dy: f32,
    line: Point<Points>,
    notches: Notches,
) -> Option<(f32, f32)> {
    let host = Host::new(surface, view);
    let d = shared::wheel_line(&host, point(Points(dx), Points(dy)), line);
    let discrete = (line.x.0 > 0.0 && dx.abs() >= line.x.0 * 0.999)
        || (line.y.0 > 0.0 && dy.abs() >= line.y.0 * 0.999);
    let can_glide = host
        .scroll(|s, _| !s.zooms() && !s.behavior.snaps() && !s.behavior.paging)
        .unwrap_or(false);
    if !surface.environment.get().reduce_motion
        && (shared::smooth_wheel(&host) || (discrete && can_glide))
    {
        shared::wheel_smooth(&host, d, notches);
        return None;
    }
    Some((d.x.0, d.y.0))
}

/// The touchpad gesture ended with velocity `(vx, vy)` points per second
/// (0 for wheels without momentum).
pub(crate) fn wheel_end(surface: &Rc<Surface>, view: &NshView, vx: f32, vy: f32) {
    shared::wheel_end(&Host::new(surface, view), vx, vy);
}

// The keyboard.

/// What a key scrolls: whether along the horizontal axis, and how.
fn key_move(key: gdk::Key, modifiers: gdk::ModifierType) -> Option<(bool, KeyMove)> {
    use gdk::Key;
    use nsh_core::scroll::KEY_LINE;
    // Ctrl / Alt / Super combinations are shortcuts (Alt+Left goes back).
    let shortcuts = gdk::ModifierType::CONTROL_MASK
        | gdk::ModifierType::ALT_MASK
        | gdk::ModifierType::SUPER_MASK;
    if modifiers.intersects(shortcuts) {
        return None;
    }
    let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
    Some(match key {
        Key::Up | Key::KP_Up => (false, KeyMove::Points(-KEY_LINE)),
        Key::Down | Key::KP_Down => (false, KeyMove::Points(KEY_LINE)),
        Key::Left | Key::KP_Left => (true, KeyMove::Points(-KEY_LINE)),
        Key::Right | Key::KP_Right => (true, KeyMove::Points(KEY_LINE)),
        Key::Page_Up | Key::KP_Page_Up => (false, KeyMove::Pages(-1.0)),
        Key::Page_Down | Key::KP_Page_Down => (false, KeyMove::Pages(1.0)),
        Key::space | Key::KP_Space if shift => (false, KeyMove::Pages(-1.0)),
        Key::space | Key::KP_Space => (false, KeyMove::Pages(1.0)),
        Key::Home | Key::KP_Home => (false, KeyMove::Start),
        Key::End | Key::KP_End => (false, KeyMove::End),
        _ => return None,
    })
}

/// Lets the keyboard scroll the surface's scroll views: arrows by a line,
/// Page Up / Page Down and Space / Shift+Space by a page, Home / End to
/// the edges. The keys go to the window (they reach it when nothing
/// focused took them) and move the innermost scroll view around the
/// focused widget, or else under the pointer, that can move that way.
/// A widget that gets the focus (Tab, a click, `focus()`) is scrolled
/// into view.
pub(crate) fn install_keyboard(surface: &Rc<Surface>) {
    let weak = Rc::downgrade(surface);
    let installed = std::cell::RefCell::new(glib::WeakRef::<gtk::Window>::new());
    surface.root.connect_realize(move |root| {
        let Some(window) = root.root().and_downcast::<gtk::Window>() else {
            return;
        };
        if installed.borrow().upgrade().as_ref() == Some(&window) {
            return;
        }
        installed.borrow().set(Some(&window));
        if let Some(surface) = weak.upgrade() {
            watch_keys(&surface, &window, root);
        }
    });
}

/// Lets the keyboard scroll the scroll views under `root` in `window`
/// (the main one, or one of the app's own with its own root view).
pub(crate) fn watch_keys(surface: &Rc<Surface>, window: &gtk::Window, root: &NshView) {
    let keys = gtk::EventControllerKey::new();
    let pressed = Rc::downgrade(surface);
    let on = root.downgrade();
    keys.connect_key_pressed(
        move |_, key, _, modifiers| match (pressed.upgrade(), on.upgrade()) {
            (Some(surface), Some(root))
                if key_pressed(&surface, &root, key, modifiers)
                    || crate::navigation::key_pressed_in(&surface, root.id(), key, modifiers) =>
            {
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        },
    );
    window.add_controller(keys);
    let weak = Rc::downgrade(surface);
    let on = root.downgrade();
    window.connect_focus_widget_notify(move |window| {
        if let (Some(surface), Some(root), Some(focus)) =
            (weak.upgrade(), on.upgrade(), GtkWindowExt::focus(window))
            && !IN_PLACE.get()
        {
            reveal(&surface, &root, &focus);
        }
    });
}

thread_local! {
    /// A focus moving without scrolling its widget into view ([`in_place`]).
    static IN_PLACE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `focus`, which moves the focus, leaving the scroll views where they
/// are (`Command::FocusInPlace`, the pointer's focus: the view is where the
/// pointer is). The window tells its new focus widget while `focus` runs.
pub(crate) fn in_place(focus: impl FnOnce()) {
    let before = IN_PLACE.replace(true);
    focus();
    IN_PLACE.set(before);
}

/// Scrolls the scroll views around the newly focused `focus` (animated)
/// so that the view hosting it shows, as iOS and Android do for the
/// focused field.
fn reveal(surface: &Rc<Surface>, root: &NshView, focus: &gtk::Widget) {
    let root = root.upcast_ref::<gtk::Widget>();
    if focus == root || !focus.is_ancestor(root) {
        return;
    }
    let Some(target) = nearest_view(focus) else {
        return;
    };
    // Content moved by the scroll views inside, which bounds measured
    // now do not show yet.
    let (mut moved_x, mut moved_y) = (0.0, 0.0);
    let mut current = target.parent_view();
    while let Some(view) = current {
        current = view.parent_view();
        if view.kind() != ViewKind::Scroll || !view.is_mapped() {
            continue;
        }
        let Some(bounds) = target.compute_bounds(&view) else {
            continue;
        };
        let Some(horizontal) = view.state().scroll.as_ref().map(|s| s.horizontal) else {
            continue;
        };
        let (start, len) = if horizontal {
            (bounds.x() - moved_x, bounds.width())
        } else {
            (bounds.y() - moved_y, bounds.height())
        };
        let moved = shared::reveal(&Host::new(surface, &view), Points(start), Points(len)).0;
        if horizontal {
            moved_x += moved;
        } else {
            moved_y += moved;
        }
    }
}

/// A key reached the window: whether it scrolled a view.
pub(crate) fn key_pressed(
    surface: &Rc<Surface>,
    root: &NshView,
    key: gdk::Key,
    modifiers: gdk::ModifierType,
) -> bool {
    let Some((horizontal, m)) = key_move(key, modifiers) else {
        return false;
    };
    if !root.is_mapped() {
        return false;
    }
    let focus = root.root().and_then(|r| r.focus());
    // Fields (and hosted widgets that scroll themselves) keep their keys,
    // also those they do not use: Down in a one-line field is no scroll.
    if focus
        .as_ref()
        .is_some_and(|f| f.is::<gtk::Text>() || f.is::<gtk::TextView>() || native_owner(f))
    {
        return false;
    }
    let sign = m.sign();
    let (dx, dy) = if horizontal { (sign, 0.0) } else { (0.0, sign) };
    let from_focus = focus
        .filter(|f| f.is_ancestor(root) || f == root.upcast_ref::<gtk::Widget>())
        .and_then(|f| nearest_view(&f));
    let target = from_focus
        .and_then(|v| key_scroll_view(&v, horizontal, dx, dy))
        .or_else(|| {
            // Under a test, the agent's pointer, not the user's.
            let at = if surface.testing() {
                crate::input::last_pointer(surface)
            } else {
                pointer(root)
            };
            let (x, y) =
                at.unwrap_or_else(|| (root.width() as f32 / 2.0, root.height() as f32 / 2.0));
            let widget = root.pick(x as f64, y as f64, gtk::PickFlags::DEFAULT)?;
            key_scroll_view(&nearest_view(&widget)?, horizontal, dx, dy)
        });
    let Some(view) = target else {
        return false;
    };
    shared::desktop_key_scroll(&Host::new(surface, &view), m, false);
    true
}

/// Whether `widget` belongs to a hosted widget (a web view, a video's
/// controls), which handles the keyboard itself.
fn native_owner(widget: &gtk::Widget) -> bool {
    !widget.is::<NshView>() && widget.ancestor(NshView::static_type()).is_some()
}

/// `widget` if it is a view, or the view it is hosted in.
fn nearest_view(widget: &gtk::Widget) -> Option<NshView> {
    widget
        .downcast_ref::<NshView>()
        .cloned()
        .or_else(|| widget.ancestor(NshView::static_type()).and_downcast())
}

/// The innermost scroll view from `view` outwards that a key moving by
/// `(dx, dy)` can move; for vertical keys one along that axis first, then
/// a horizontal one (as vertical wheels move those).
fn key_scroll_view(view: &NshView, horizontal: bool, dx: f32, dy: f32) -> Option<NshView> {
    nsh_core::input::key_scroll_target(
        std::iter::successors(Some(view.clone()), NshView::parent_view),
        horizontal,
        |v| v.state().scroll.as_ref().map(|s| s.horizontal),
        |v| v.kind() == ViewKind::Scroll && can_scroll(v, dx, dy),
        listens_to_scroll_intent,
    )
}

pub(crate) fn listens_to_scroll_intent(view: &NshView) -> bool {
    let state = view.state();
    state.events.contains(EventKind::ScrollIntent)
        && state.scroll.as_ref().is_some_and(|s| s.behavior.enabled)
}

/// The pointer in `root`'s coordinates, if it is over its window.
fn pointer(root: &NshView) -> Option<(f32, f32)> {
    let native = root.native()?;
    let pointer = root.display().default_seat()?.pointer()?;
    let (x, y, _) = native.surface()?.device_position(&pointer)?;
    let (tx, ty) = native.surface_transform();
    let p = native.compute_point(
        root,
        &graphene::Point::new((x - tx) as f32, (y - ty) as f32),
    )?;
    let inside =
        p.x() >= 0.0 && p.y() >= 0.0 && p.x() < root.width() as f32 && p.y() < root.height() as f32;
    inside.then(|| (p.x(), p.y()))
}

#[cfg(test)]
mod tests {
    use nsh_core::scroll::KEY_LINE;

    use super::*;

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
    fn the_content_fade_follows_the_offset_and_leaves_the_pinned_bar_out() {
        crate::gtk_test::run(|| {
            let view = NshView::new(2, ViewKind::Scroll);
            {
                let mut state = view.state_mut();
                state.frame = crate::gtk_test::frame(0.0, 0.0, 200.0, 100.0);
                let s = state.scroll.as_mut().unwrap();
                s.content = nsh_core::geometry::size(Points(200.0), Points(300.0));
            }
            assert_eq!(content_fade(&view.state()), None, "no fade set");
            view.state_mut()
                .scroll
                .as_mut()
                .unwrap()
                .behavior
                .fading_edge = nsh_core::FadingEdge::both(Points(20.0));
            // At the top: only the bottom fades, over the view's height.
            assert_eq!(
                content_fade(&view.state()),
                Some((
                    false,
                    100.0,
                    [(1.0, 0.0), (1.0, 0.2), (1.0, 0.8), (0.0, 1.0)]
                ))
            );
            // Half the length down: the top fade is half grown in.
            view.state_mut().scroll.as_mut().unwrap().y = Points(10.0);
            assert_eq!(content_fade(&view.state()).unwrap().2[0], (0.5, 0.0));

            let mut bar = StickyCell::default();
            bar.cell = 6;
            bar.pinned = true;
            view.state_mut().scroll.as_mut().unwrap().sticky = vec![sticky_cell(4, 0.0, 50.0), bar];
            assert!(
                !pinned_to_viewport(&view.state(), 4),
                "a sticky header is content"
            );
            assert!(pinned_to_viewport(&view.state(), 6), "the built-in bar");
        });
    }

    #[test]
    fn a_right_to_left_list_fades_the_side_its_content_goes_on() {
        crate::gtk_test::run(|| {
            let view = NshView::new(2, ViewKind::Scroll);
            let opacities = |x: f32| {
                let mut state = view.state_mut();
                state.frame = crate::gtk_test::frame(0.0, 0.0, 100.0, 40.0);
                let s = state.scroll.as_mut().unwrap();
                s.content = nsh_core::geometry::size(Points(300.0), Points(40.0));
                s.horizontal = true;
                s.mirrored = true;
                s.x = Points(x);
                s.behavior.fading_edge = nsh_core::FadingEdge {
                    start: Points(20.0),
                    end: Points(40.0),
                };
                drop(state);
                let [left, a, b, right] = content_fade(&view.state()).unwrap().2;
                assert_eq!(
                    (a.1, b.1),
                    (0.2, 0.6),
                    "`start` is the left, `end` the right"
                );
                (left.0, right.0)
            };
            // It starts at its right: more of it lies to the left only.
            assert_eq!(opacities(0.0), (0.0, 1.0));
            assert_eq!(opacities(100.0), (0.0, 0.0));
            assert_eq!(opacities(190.0), (0.5, 0.0), "near its left end");
            assert_eq!(opacities(200.0), (1.0, 0.0));
        });
    }

    #[test]
    fn keypad_space_scrolls_like_space() {
        use gdk::{Key, ModifierType as M};
        for modifiers in [M::empty(), M::SHIFT_MASK, M::CONTROL_MASK] {
            assert_eq!(
                key_move(Key::KP_Space, modifiers),
                key_move(Key::space, modifiers)
            );
        }
    }

    #[test]
    fn scroll_keys() {
        use gdk::{Key, ModifierType as M};
        assert_eq!(
            key_move(Key::Down, M::empty()),
            Some((false, KeyMove::Points(KEY_LINE)))
        );
        assert_eq!(
            key_move(Key::Left, M::empty()),
            Some((true, KeyMove::Points(-KEY_LINE)))
        );
        assert_eq!(
            key_move(Key::space, M::SHIFT_MASK),
            Some((false, KeyMove::Pages(-1.0)))
        );
        assert_eq!(key_move(Key::End, M::empty()), Some((false, KeyMove::End)));
        assert_eq!(key_move(Key::Left, M::ALT_MASK), None);
        assert_eq!(key_move(Key::a, M::empty()), None);
    }

    #[test]
    fn discrete_wheel_notches_glide_by_default_while_hi_res_fractions_stay_direct() {
        use nsh_core::{MountItem, ROOT_ID, geometry::size};

        use crate::gtk_test::{apply, frame, run, surface, view};

        run(|| {
            let surface = surface();
            apply(
                &surface,
                &[
                    MountItem::Create {
                        id: 2,
                        kind: ViewKind::Scroll,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 2,
                        frame: frame(0.0, 0.0, 300.0, 400.0),
                    },
                    MountItem::ScrollContent {
                        id: 2,
                        size: size(Points(300.0), Points(2000.0)),
                    },
                ],
            );
            let scroll = view(&surface, 2);
            let line = point(Points(40.0), Points(50.0));

            // Whole discrete notch glides by default when reduce_motion is off.
            assert_eq!(
                wheel_notch(&surface, &scroll, 0.0, 50.0, line, Notches::new(1.0, 0.0)),
                None
            );

            // Fractional hi-res wheel step (1/8 notch) stays direct unless smoothWheel is set.
            assert_eq!(
                wheel_notch(&surface, &scroll, 0.0, 6.25, line, Notches::new(0.125, 0.0)),
                Some((0.0, 6.25))
            );

            // Explicit smoothWheel glides fractional steps too.
            let smooth = ScrollBehavior {
                smooth_wheel: true,
                ..Default::default()
            };
            behavior(&surface, &scroll, &smooth);
            assert_eq!(
                wheel_notch(&surface, &scroll, 0.0, 6.25, line, Notches::new(0.125, 0.0)),
                None
            );

            // Paging disables smooth gliding so notches snap directly.
            let paging = ScrollBehavior {
                paging: true,
                ..Default::default()
            };
            behavior(&surface, &scroll, &paging);
            assert_eq!(
                wheel_notch(&surface, &scroll, 0.0, 50.0, line, Notches::new(1.0, 0.0)),
                Some((0.0, 50.0))
            );

            // reduce_motion disables gliding on discrete notches too.
            behavior(&surface, &scroll, &ScrollBehavior::default());
            let mut env = surface.environment.get();
            env.reduce_motion = true;
            surface.environment.set(env);
            assert_eq!(
                wheel_notch(&surface, &scroll, 0.0, 50.0, line, Notches::new(1.0, 0.0)),
                Some((0.0, 50.0))
            );
        });
    }

    fn sticky_cell(cell: nsh_core::NodeId, start: f32, end: f32) -> StickyCell {
        let mut s = StickyCell::default();
        s.cell = cell;
        s.start = Points(start);
        s.end = Points(end);
        s
    }

    #[test]
    fn sticky_cells_stay_on_top_after_batch_inserts() {
        use nsh_core::{MountItem, NodeId, ROOT_ID};

        use crate::gtk_test::{run, surface, view};

        run(|| {
            let surface = surface();
            let apply_batch = |items: &[MountItem]| {
                let mut mounter = surface.mounter.borrow_mut();
                for item in items {
                    mounter.apply(&surface, item);
                }
                mounter.end_batch(&surface);
            };
            let child_ids = |scroll: &NshView| -> Vec<NodeId> {
                let mut ids = Vec::new();
                let mut cur = scroll.first_child();
                while let Some(w) = cur {
                    if let Some(v) = w.downcast_ref::<NshView>() {
                        ids.push(v.id());
                    }
                    cur = w.next_sibling();
                }
                ids
            };

            // Mount scroll view 2 with sticky header 10, normal row 11, and built-in bar 12.
            apply_batch(&[
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::Scroll,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::Create {
                    id: 10,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 2,
                    child: 10,
                    before: None,
                },
                MountItem::Create {
                    id: 11,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 2,
                    child: 11,
                    before: None,
                },
                MountItem::Create {
                    id: 12,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 2,
                    child: 12,
                    before: None,
                },
                MountItem::StickyCells {
                    id: 2,
                    cells: vec![sticky_cell(10, 0.0, 200.0), sticky_cell(12, 0.0, 1000.0)],
                },
            ]);
            let scroll = view(&surface, 2);
            assert_eq!(child_ids(&scroll), vec![11, 10, 12]);

            // Insert new rows before the bar and at the end in one batch: sticky cells stay on
            // top in their relative order, with the bar last.
            apply_batch(&[
                MountItem::Create {
                    id: 13,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 2,
                    child: 13,
                    before: Some(12),
                },
                MountItem::Create {
                    id: 14,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 2,
                    child: 14,
                    before: None,
                },
                MountItem::Create {
                    id: 15,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 2,
                    child: 15,
                    before: None,
                },
            ]);
            assert_eq!(child_ids(&scroll), vec![11, 13, 14, 15, 10, 12]);

            // Clearing StickyCells leaves future inserts in normal order.
            apply_batch(&[
                MountItem::StickyCells {
                    id: 2,
                    cells: Vec::new(),
                },
                MountItem::Create {
                    id: 16,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 2,
                    child: 16,
                    before: None,
                },
            ]);
            assert_eq!(child_ids(&scroll), vec![11, 13, 14, 15, 10, 12, 16]);
        });
    }

    #[test]
    #[ignore = "benchmark: sticky scroll batch inserts"]
    fn bench_sticky_insert_batch() {
        use std::time::Instant;

        use nsh_core::{MountItem, NodeId, ROOT_ID};

        use crate::gtk_test::{run, surface, view};

        let ran = run(|| {
            let apply_batch = |surface: &Rc<Surface>, items: &[MountItem]| {
                let mut mounter = surface.mounter.borrow_mut();
                for item in items {
                    mounter.apply(surface, item);
                }
                mounter.end_batch(surface);
            };
            let run_case = |rows: usize, stickies: usize, append_rows: usize, warm: bool| {
                let surface = surface();
                let mut init = vec![
                    MountItem::Create {
                        id: 2,
                        kind: ViewKind::Scroll,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                ];
                let mut cells = Vec::with_capacity(stickies);
                for s in 0..stickies {
                    let id = 10 + s as NodeId;
                    init.push(MountItem::Create {
                        id,
                        kind: ViewKind::View,
                    });
                    init.push(MountItem::Insert {
                        parent: 2,
                        child: id,
                        before: None,
                    });
                    cells.push(sticky_cell(id, (s * 200) as f32, ((s + 1) * 200) as f32));
                }
                init.push(MountItem::StickyCells { id: 2, cells });
                apply_batch(&surface, &init);

                let base = 10 + stickies as NodeId;
                let mut batch = Vec::with_capacity(rows * 2);
                for i in 0..rows {
                    let id = base + i as NodeId;
                    batch.push(MountItem::Create {
                        id,
                        kind: ViewKind::View,
                    });
                    batch.push(MountItem::Insert {
                        parent: 2,
                        child: id,
                        before: None,
                    });
                }
                // Cold: no spare widgets, as when a batch comes before the
                // main thread was idle. Warm: the spares made while idle.
                if warm {
                    crate::view::fill_spares();
                } else {
                    crate::view::drop_spares();
                }
                let t0 = Instant::now();
                apply_batch(&surface, &batch);
                let mount_ms = t0.elapsed().as_secs_f64() * 1000.0;

                let scroll = view(&surface, 2);
                let mut last = scroll.last_child();
                for expected in (10..10 + stickies as NodeId).rev() {
                    let got = last
                        .as_ref()
                        .and_then(|w| w.downcast_ref::<NshView>())
                        .map(NshView::id);
                    assert_eq!(got, Some(expected));
                    last = last.and_then(|w| w.prev_sibling());
                }

                let mut append = Vec::with_capacity(append_rows * 2);
                let append_base = base + rows as NodeId;
                for i in 0..append_rows {
                    let id = append_base + i as NodeId;
                    append.push(MountItem::Create {
                        id,
                        kind: ViewKind::View,
                    });
                    append.push(MountItem::Insert {
                        parent: 2,
                        child: id,
                        before: None,
                    });
                }
                if !warm {
                    crate::view::drop_spares();
                }
                let t1 = Instant::now();
                apply_batch(&surface, &append);
                let append_ms = t1.elapsed().as_secs_f64() * 1000.0;
                (mount_ms, append_ms)
            };

            // Warm up GTK types once.
            let _ = run_case(20, 4, 10, false);
            for warm in [false, true] {
                for (rows, stickies, append_rows) in [(1_000, 20, 200), (2_000, 20, 200)] {
                    let (mount_ms, append_ms) = run_case(rows, stickies, append_rows, warm);
                    let spares = if warm { "warm" } else { "cold" };
                    println!(
                        "linux_gtk rows={rows} sticky={stickies} spares={spares} mount_ms={mount_ms:.3} append_{append_rows}_ms={append_ms:.3}"
                    );
                }
            }
        });
        assert!(
            ran.is_some(),
            "GTK display required (run under xvfb-run -a)"
        );
    }
}
