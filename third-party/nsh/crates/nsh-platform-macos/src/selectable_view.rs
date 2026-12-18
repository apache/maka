//! Selectable views (`ViewProps::selectable_view`, `View`'s
//! `selectable`): one selection across the texts of a view's subtree, from a
//! point in one text to a point in another, as a browser selects across a
//! page. The texts that take part are those not `selectable={false}`, in
//! document order (subviews are in mount order); an area inside another is
//! part of the outer one. Texts outside areas keep their own selection
//! ([`crate::text::Selection`]).
//!
//! The logic is [`nsh_core::selection::SelectionModel`]'s; this module
//! lists an area's texts for it ([`Texts`]: content, content boxes in the
//! area's coordinates, CoreText hit tests), feeds it the mouse ([`down`],
//! [`drag`], [`up`] from [`crate::input`]; Cmd+A, Cmd+C, Escape and the
//! keys that extend it ([`extend_by_key`]) through [`crate::text`]) and sets each text's part of it, which
//! [`crate::text::draw`] highlights as a single text's selection. The
//! surface keeps the selection of the area last pressed
//! ([`AreaSelection`], in [`crate::text::Selected`]); a press anywhere else
//! clears it, and the texts are listed again after each batch while it
//! selects something ([`end_batch`]).

use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
    sync::Arc,
};

use nsh_core::{
    AttributedText, Bounds, EventKind, EventPayload, NodeId, PayloadValue, Point, Points, ViewKind,
    geometry::{bounds, point, size},
    selection::{
        Direction, KeptRows, Movement, SelectionModel, SelectionTexts, TextPosition, TextTree,
        autoscroll_step, list_texts,
    },
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use rustc_hash::FxHashSet;

use crate::{
    surface::Surface,
    view::{NshView, ViewObj},
};

/// How far (points) the mouse moves before a press in an area selects, as
/// on a single text (`crate::text`'s slops).
const SLOP: f32 = 3.0;
/// The same over a press target (links, `onPress`).
const SLOP_PRESS: f32 = 10.0;

/// The texts of an area at one moment, in document order.
#[derive(Default)]
struct Texts {
    views: Vec<NshView>,
    contents: Vec<Arc<AttributedText>>,
    /// Each view's origin in the area's coordinates, and the zoom it shows
    /// at there (zoomable scroll views between them).
    origins: Vec<((f32, f32), f32)>,
    /// Each text's content box in the area's coordinates.
    frames: Vec<Bounds<Points>>,
    /// The list marker beside each text (`selection::marker_of`).
    markers: Vec<Option<String>>,
}

impl SelectionTexts for Texts {
    fn len(&self) -> usize {
        self.views.len()
    }

    fn content(&self, i: usize) -> &str {
        &self.contents[i].text
    }

    fn copied(&self, i: usize, range: std::ops::Range<u32>) -> String {
        self.contents[i].copied_text(range)
    }

    fn attributed(&self, i: usize) -> Option<&AttributedText> {
        Some(&self.contents[i])
    }

    fn frame(&self, i: usize) -> Bounds<Points> {
        self.frames[i]
    }

    fn offset_at(&self, i: usize, p: Point<Points>) -> u32 {
        let ((x, y), z) = self.origins[i];
        crate::text::caret_at(&self.views[i].state(), (p.x.0 - x) / z, (p.y.0 - y) / z)
    }

    fn key(&self, i: usize) -> u64 {
        u64::from(self.views[i].id())
    }

    fn continues(&self, i: usize) -> bool {
        self.views[i].state().props().continues_text
    }

    fn marker(&self, i: usize) -> Option<&str> {
        self.markers[i].as_deref()
    }

    fn range_bounds(&self, i: usize, range: Range<u32>) -> Option<Bounds<Points>> {
        let ((x, y), z) = self.origins[i];
        crate::text::range_rects(&self.views[i].state(), range.start, range.end)
            .into_iter()
            .map(|r| {
                bounds(
                    point(
                        Points(x + r.origin.x as f32 * z),
                        Points(y + r.origin.y as f32 * z),
                    ),
                    size(
                        Points(r.size.width as f32 * z),
                        Points(r.size.height as f32 * z),
                    ),
                )
            })
            .reduce(|a, b| a.union(&b))
    }
}

/// Lists the texts of `area`'s subtree (`selection::list_texts`, as the
/// core lists a list item's).
fn collect(area: &NshView) -> Texts {
    let mut texts = Texts::default();
    for listed in list_texts(&Views, area) {
        texts.views.push(listed.view);
        texts.contents.push(listed.text);
        texts
            .origins
            .push(((listed.origin.x.0, listed.origin.y.0), listed.zoom));
        texts.frames.push(listed.frame);
        texts.markers.push(listed.marker);
    }
    texts
}

/// The views of a window, as `selection::list_texts` walks them.
struct Views;

impl TextTree for Views {
    type View = NshView;

    fn hidden(&self, view: &NshView) -> bool {
        view.is_hidden()
    }

    fn text(&self, view: &NshView) -> Option<(Arc<AttributedText>, Bounds<Points>)> {
        let state = view.state();
        let drawn = state.text.as_ref()?;
        Some((drawn.text.clone(), drawn.content))
    }

    fn children(&self, view: &NshView, out: &mut Vec<(NshView, Bounds<Points>)>) {
        for child in view.child_views() {
            let frame = child.ns().frame();
            let frame = bounds(
                point(Points(frame.origin.x as f32), Points(frame.origin.y as f32)),
                size(
                    Points(frame.size.width as f32),
                    Points(frame.size.height as f32),
                ),
            );
            out.push((child, frame));
        }
    }

    // Children sit in the container's bounds, which scroll views move: by
    // their offset, which shows as a layer transform before the bounds
    // have it, and zoom.
    fn content_offset(&self, view: &NshView) -> (Point<Points>, f32) {
        let (x, y) = crate::scroll::bounds_origin(view);
        (point(Points(x), Points(y)), crate::scroll::zoom(view))
    }
}

/// The selectable view `view` is in: its outermost ancestor (or itself)
/// that is one.
pub(crate) fn area_of(view: &NshView) -> Option<NshView> {
    let mut found = None;
    let mut current = Some(view.clone());
    while let Some(v) = current {
        if v.state().props().selectable_view {
            found = Some(v.clone());
        }
        current = v.parent_view();
    }
    found
}

/// The area a press on `view` selects in: its area, unless `view` is a
/// text kept out (`selectable={false}`).
pub(crate) fn target(view: &NshView) -> Option<NshView> {
    let out = view
        .state()
        .text
        .as_ref()
        .is_some_and(|t| t.text.selectable == Some(false));
    if out { None } else { area_of(view) }
}

/// Whether `view` (whose state is `state`) is a text of an area: the
/// pointer over it is the I-beam.
pub(crate) fn is_area_text(view: &NshView, state: &crate::view::ViewState) -> bool {
    state
        .text
        .as_ref()
        .is_some_and(|t| t.text.selectable != Some(false))
        && area_of(view).is_some()
        && !in_control(view)
}

/// Whether `view` is a selectable view (the pointer selects in it).
pub(crate) fn is_area(view: &NshView) -> bool {
    view.state().props().selectable_view
}

/// The selection of the area last pressed.
#[derive(Default)]
pub(crate) struct AreaSelection {
    active: RefCell<Option<Active>>,
    /// The autoscroll's frame callback runs ([`autoscroll`]).
    scrolling: Cell<bool>,
}

struct Active {
    area: objc2::rc::Weak<ViewObj>,
    model: SelectionModel,
    /// The texts that show a part of it.
    shown: Vec<objc2::rc::Weak<ViewObj>>,
    /// The pressed button moved far enough to select.
    dragging: Cell<bool>,
    /// The press began over a press target.
    over_press: bool,
    /// Where the pointer is while it drags (root coordinates).
    pointer: Cell<Option<(f32, f32)>>,
    /// The virtual list rows its ends are in, kept rendered.
    kept: KeptRows,
    /// The selected text and its box last reported to the area's
    /// `onSelectionChange`.
    reported: Selected,
}

impl Active {
    fn new(area: &NshView) -> Self {
        Self {
            area: objc2::rc::Weak::from(&**area),
            model: SelectionModel::new(),
            shown: Vec::new(),
            dragging: Cell::new(false),
            over_press: false,
            pointer: Cell::new(None),
            kept: KeptRows::default(),
            reported: Selected::default(),
        }
    }

    fn area(&self) -> Option<NshView> {
        let view = self.area.load()?;
        NshView::from_ns(&view)
    }

    /// Sets each text's part of the selection, and clears it where the
    /// texts no longer take part.
    fn show(&mut self, surface: &Surface, texts: &Texts) {
        if let Some(nodes) = self.kept.changed(&self.model) {
            keep_rendered(surface, nodes);
        }
        let mut parts = vec![None; texts.len()];
        for (i, range) in self.model.ranges(texts) {
            parts[i] = Some((range.start, range.end));
        }
        let listed: FxHashSet<*const ViewObj> =
            texts.views.iter().map(|v| &**v as *const ViewObj).collect();
        for old in self.shown.drain(..) {
            if let Some(view) = old.load().and_then(|v| NshView::from_ns(&v))
                && !listed.contains(&(&*view as *const ViewObj))
            {
                crate::text::set_area_range(&view, None);
            }
        }
        for (view, part) in texts.views.iter().zip(parts) {
            crate::text::set_area_range(view, part);
            if part.is_some() {
                self.shown.push(objc2::rc::Weak::from(&**view));
            }
        }
    }

    /// Clears every text's part.
    fn hide(&mut self, surface: &Surface) {
        if let Some(nodes) = self.kept.release() {
            keep_rendered(surface, nodes);
        }
        for old in self.shown.drain(..) {
            if let Some(view) = old.load().and_then(|v| NshView::from_ns(&v)) {
                crate::text::set_area_range(&view, None);
            }
        }
    }
}

/// What `onSelectionChange` reports: the selected text, where it starts,
/// the box around it in the area and its ends.
#[derive(Debug, Clone, Default, PartialEq)]
struct Selected {
    text: String,
    start: u32,
    bounds: Option<Bounds<Points>>,
    /// The anchor's and the focus's text nodes and offsets
    /// (`SelectionModel::ends`), which the core places in list items.
    ends: Option<[(u64, u32); 2]>,
    dragging: bool,
}

/// Reports the selected text of the area that has the selection to its
/// `onSelectionChange` when it changed, or its box moved (after the
/// selection's borrow ends: the handler may change what is shown).
fn report(surface: &Surface) {
    let change = {
        let mut active = surface.selection.area.active.borrow_mut();
        let Some(active) = active.as_mut() else {
            return;
        };
        let Some(area) = active.area() else {
            return;
        };
        let (id, listens) = {
            let s = area.state();
            (s.id, s.events.contains(EventKind::SelectionChange))
        };
        if !listens {
            return;
        }
        let selected = if active.model.is_empty() {
            Selected::default()
        } else {
            let texts = collect(&area);
            let text = active.model.text(&texts);
            let dragging = !text.is_empty() && active.dragging.get();
            Selected {
                text,
                start: active.model.start_offset(&texts),
                bounds: active.model.selected_bounds(&texts),
                ends: active.model.ends(&texts),
                dragging,
            }
        };
        if selected == active.reported {
            return;
        }
        active.reported.clone_from(&selected);
        (id, selected)
    };
    send(surface, change);
}

/// Sends `onSelectionChange` with `selected` to view `id`.
fn send(surface: &Surface, (id, selected): (NodeId, Selected)) {
    let mut fields = vec![
        ("text", PayloadValue::Str(selected.text)),
        ("start", PayloadValue::Number(f64::from(selected.start))),
        ("dragging", PayloadValue::Bool(selected.dragging)),
    ];
    if let Some(bounds) = selected.bounds {
        fields.push(("bounds", PayloadValue::Bounds(bounds)));
    }
    if let Some(ends) = selected.ends {
        fields.extend(nsh_core::selection::end_fields(ends));
    }
    surface.event(id, EventKind::SelectionChange, EventPayload::Map(fields));
}

impl AreaSelection {
    /// `ref.clearSelection()` on `view` (`Command::ClearSelection`): clears
    /// the selection when its selectable view is `view`, inside it or
    /// around it.
    pub(crate) fn clear_in(&self, surface: &Surface, view: &NshView) {
        let within = |inner: &NshView, outer: &NshView| {
            let mut current = Some(inner.clone());
            while let Some(v) = current {
                if &v == outer {
                    return true;
                }
                current = v.parent_view();
            }
            false
        };
        let area = self.active.borrow().as_ref().and_then(Active::area);
        if area.is_some_and(|a| within(&a, view) || within(view, &a)) {
            self.clear(surface);
        }
    }

    /// `ref.selectAll()` on `view` (`Command::SelectAll`): selects every
    /// text of the selectable view `view` is or is inside, as Cmd+A does.
    pub(crate) fn select_in(&self, surface: &Surface, view: &NshView) {
        let Some(area) = area_of(view) else {
            return;
        };
        if !self.is(&area) {
            // Another area's selection, or a single text's, ends first.
            crate::text::clear(surface);
            *self.active.borrow_mut() = Some(Active::new(&area));
        }
        self.select_all(surface);
    }

    /// Whether `area` has the selection.
    pub(crate) fn is(&self, area: &NshView) -> bool {
        self.active
            .borrow()
            .as_ref()
            .and_then(Active::area)
            .is_some_and(|a| &a == area)
    }

    /// Clears the selection and forgets the area.
    pub(crate) fn clear(&self, surface: &Surface) {
        let active = self.active.borrow_mut().take();
        if let Some(mut active) = active {
            active.hide(surface);
            if active.reported != Selected::default()
                && let Some(area) = active.area()
            {
                let id = area.state().id;
                send(surface, (id, Selected::default()));
            }
        }
    }

    /// Whether something is selected.
    pub(crate) fn has_selection(&self) -> bool {
        self.active
            .borrow()
            .as_ref()
            .is_some_and(|a| !a.model.is_empty())
    }

    /// The selected text, as a copy gives it (`None` without a selection,
    /// or one of hidden characters only).
    pub(crate) fn text(&self) -> Option<String> {
        let active = self.active.borrow();
        let active = active.as_ref().filter(|a| !a.model.is_empty())?;
        let texts = collect(&active.area()?);
        Some(active.model.text(&texts)).filter(|t| !t.is_empty())
    }

    /// The selected text and its HTML ([`SelectionModel::html`]: with
    /// bold, italic or links), as a copy puts them on the pasteboard
    /// (`None` as [`Self::text`]).
    pub(crate) fn copy(&self) -> Option<(String, Option<String>)> {
        let active = self.active.borrow();
        let active = active.as_ref().filter(|a| !a.model.is_empty())?;
        let texts = collect(&active.area()?);
        let text = active.model.text(&texts);
        (!text.is_empty()).then(|| (text, active.model.html(&texts)))
    }

    /// Selects every text of the area last pressed (Cmd+A). False without
    /// one.
    pub(crate) fn select_all(&self, surface: &Surface) -> bool {
        let mut guard = self.active.borrow_mut();
        let Some(active) = guard.as_mut() else {
            return false;
        };
        let Some(area) = active.area() else {
            return false;
        };
        let texts = collect(&area);
        active.model.select_all(&texts);
        active.show(surface, &texts);
        // `report` borrows the area again.
        drop(guard);
        report(surface);
        true
    }
}

/// Sets a single text's range through its owning selectable area, so AX and
/// pointer selections share copying, highlights and onSelectionChange.
pub(crate) fn select_range(surface: &Surface, view: &NshView, range: Range<u32>) -> bool {
    let Some(area) = target(view) else {
        return false;
    };
    let texts = collect(&area);
    let Some(index) = texts.views.iter().position(|v| v.id() == view.id()) else {
        return false;
    };
    if !surface.selection.area.is(&area) {
        crate::text::clear(surface);
    }
    let mut guard = surface.selection.area.active.borrow_mut();
    let active = guard.get_or_insert_with(|| Active::new(&area));
    active.model.select_range(
        &texts,
        TextPosition::new(index, range.start),
        TextPosition::new(index, range.end),
    );
    active.show(surface, &texts);
    drop(guard);
    report(surface);
    true
}

/// The primary button went down at `(x, y)` (root coordinates) in `area`,
/// the `clicks`th click in a row; `over_press` if a press target is under
/// it. Clears any other selection; one click puts the anchor (a drag past
/// the slop selects), two select a word, three a text, Shift extends.
#[allow(clippy::too_many_arguments)]
pub(crate) fn down(
    surface: &Surface,
    area: &NshView,
    x: f32,
    y: f32,
    clicks: usize,
    shift: bool,
    over_press: bool,
) {
    let selection = &surface.selection;
    if !selection.area.is(area) {
        crate::text::clear(surface);
    }
    let (lx, ly) = crate::input::local(surface, area, x, y);
    let texts = collect(area);
    let mut selection_slot = selection.area.active.borrow_mut();
    let active = selection_slot.get_or_insert_with(|| Active::new(area));
    let clicks = clicks.max(1) as u32;
    active.over_press = over_press;
    active.dragging.set(clicks > 1 || shift);
    // Content may have changed since the last batch looked.
    active.model.texts_changed(&texts);
    active
        .model
        .press(&texts, point(Points(lx), Points(ly)), clicks, shift);
    active.show(surface, &texts);
    drop(selection_slot);
    report(surface);
}

/// A key extends the selection of the area last pressed (Shift with an
/// arrow key, Home or End): its focus moves by `movement` towards
/// `direction`, and the scroll views around the area show where it went.
/// False when nothing was pressed in an area: the key scrolls instead.
pub(crate) fn extend_by_key(
    surface: &Rc<Surface>,
    movement: Movement,
    direction: Direction,
) -> bool {
    let caret = {
        let mut slot = surface.selection.area.active.borrow_mut();
        let Some(active) = slot.as_mut() else {
            return false;
        };
        let Some(area) = active.area() else {
            return false;
        };
        let texts = collect(&area);
        // Content may have changed since the last batch looked.
        active.model.texts_changed(&texts);
        if active.model.focus().is_none() {
            return false;
        }
        if active.model.extend(&texts, movement, direction) {
            active.show(surface, &texts);
        }
        // In the focus's text view: the scroll views around it reveal it.
        let focus = active.model.focus().map(|f| f.text);
        active
            .model
            .focus_caret(&texts)
            .zip(focus)
            .map(|(caret, i)| {
                let ((x, y), z) = texts.origins[i];
                let rect = CGRect::new(
                    CGPoint::new(
                        f64::from((caret.left().0 - x) / z),
                        f64::from((caret.top().0 - y) / z),
                    ),
                    CGSize::new(0.0, f64::from(caret.size.height.0 / z)),
                );
                (texts.views[i].clone(), rect)
            })
    };
    report(surface);
    if let Some((view, rect)) = caret {
        crate::scroll::reveal_rect(surface, &view, rect);
    }
    true
}

/// The primary button, pressed in `area`, moved by `(dx, dy)` from where it
/// went down, to `(x, y)` (root coordinates). True while the drag selects
/// (past a slop): presses must not fire then. Past the edge of a scroll
/// view around the area, that scrolls ([`autoscroll`]).
pub(crate) fn drag(
    surface: &Rc<Surface>,
    area: &NshView,
    dx: f32,
    dy: f32,
    x: f32,
    y: f32,
) -> bool {
    {
        let active = surface.selection.area.active.borrow();
        let Some(active) = active.as_ref() else {
            return false;
        };
        if !active.dragging.get() {
            let slop = if active.over_press { SLOP_PRESS } else { SLOP };
            if dx.hypot(dy) <= slop {
                return false;
            }
            active.dragging.set(true);
        }
        active.pointer.set(Some((x, y)));
    }
    extend(surface, area, x, y);
    if past_edge(surface, area, x, y).is_some() {
        autoscroll(surface);
    }
    true
}

/// The selection's focus follows the pointer at `(x, y)` (root
/// coordinates).
fn extend(surface: &Surface, area: &NshView, x: f32, y: f32) {
    let (lx, ly) = crate::input::local(surface, area, x, y);
    let texts = collect(area);
    let mut slot = surface.selection.area.active.borrow_mut();
    let Some(active) = slot.as_mut() else {
        return;
    };
    if active.model.drag(&texts, point(Points(lx), Points(ly))) {
        active.show(surface, &texts);
        drop(slot);
        report(surface);
    }
}

/// The primary button, pressed in an area, went up. True if it ended a
/// selecting drag.
pub(crate) fn up(surface: &Surface) -> bool {
    let ended = surface
        .selection
        .area
        .active
        .borrow()
        .as_ref()
        .is_some_and(|a| {
            a.pointer.set(None);
            a.dragging.replace(false)
        });
    if ended {
        report(surface);
    }
    ended
}

/// The innermost scroll view around the selection's focus that can still
/// move toward where the pointer at `(x, y)` (root coordinates) is near or
/// past its edge, and its step per 60 Hz frame ([`autoscroll_step`]): one
/// inside `area` (a wide table's horizontal scroll, #2996), then those
/// around it. Without a focus, from `area` out.
fn past_edge(surface: &Surface, area: &NshView, x: f32, y: f32) -> Option<(NshView, f32, f32)> {
    let mut current = Some(focus_view(surface, area).unwrap_or_else(|| area.clone()));
    while let Some(view) = current {
        if view.kind() == ViewKind::Scroll {
            let (lx, ly) = crate::input::local(surface, &view, x, y);
            let frame = view.state().frame.size;
            let horizontal = view.state().scroll.as_ref().is_some_and(|s| s.horizontal);
            // Along its axis only.
            let (dx, dy) = if horizontal {
                (autoscroll_step(Points(lx), frame.width).0, 0.0)
            } else {
                (0.0, autoscroll_step(Points(ly), frame.height).0)
            };
            if (dx != 0.0 || dy != 0.0) && crate::scroll::can_scroll(&view, dx, dy) {
                return Some((view, dx, dy));
            }
        }
        current = view.parent_view();
    }
    None
}

/// The text the selection's focus is in, in `area`.
fn focus_view(surface: &Surface, area: &NshView) -> Option<NshView> {
    let focus = surface
        .selection
        .area
        .active
        .borrow()
        .as_ref()?
        .model
        .focus()?;
    collect(area).views.get(focus.text).cloned()
}

/// Starts scrolling on every frame while the selecting pointer stays past
/// the edge of a scroll view around the area, held still too: faster the
/// further past, the selection extended each frame. It stops when the
/// button goes up, the pointer comes back inside or the content ends.
fn autoscroll(surface: &Rc<Surface>) {
    if surface.selection.area.scrolling.replace(true) {
        return;
    }
    let mut last = None;
    surface.add_draw_callback(move |surface, now| {
        // Frames as long as at 60 Hz move as far whatever the display's
        // rate.
        let scale = last.map_or(1.0, |l: f64| ((now - l) * 60.0).clamp(0.25, 4.0) as f32);
        last = Some(now);
        let going = autoscroll_frame(surface, scale);
        if !going {
            surface.selection.area.scrolling.set(false);
        }
        going
    });
}

/// One frame of the autoscroll; false when it is over.
fn autoscroll_frame(surface: &Rc<Surface>, scale: f32) -> bool {
    let target = {
        let active = surface.selection.area.active.borrow();
        active
            .as_ref()
            .filter(|a| a.dragging.get())
            .and_then(|a| Some((a.area()?, a.pointer.get()?)))
    };
    let Some((area, (x, y))) = target else {
        return false;
    };
    let Some((view, dx, dy)) = past_edge(surface, &area, x, y) else {
        return false;
    };
    let step = |d: f32| d * scale;
    if !crate::scroll::autoscroll(surface, &view, step(dx), step(dy)) {
        return false;
    }
    extend(surface, &area, x, y);
    true
}

/// The batch is applied: the texts of the area that has a selection are
/// listed again (new content, texts added or gone).
pub(crate) fn end_batch(surface: &Surface) {
    let mut slot = surface.selection.area.active.borrow_mut();
    let Some(active) = slot.as_mut() else {
        return;
    };
    let Some(area) = active.area() else {
        // The area is gone.
        active.hide(surface);
        *slot = None;
        return;
    };
    if !area.state().props().selectable_view {
        drop(slot);
        surface.selection.area.clear(surface);
        return;
    }
    if active.model.is_empty() && !active.dragging.get() {
        return;
    }
    let texts = collect(&area);
    active.model.texts_changed(&texts);
    active.show(surface, &texts);
    drop(slot);
    report(surface);
}

/// Keeps the virtual list rows of `nodes` rendered (none: lets go).
fn keep_rendered(surface: &Surface, nodes: Vec<u64>) {
    let nodes = nodes
        .into_iter()
        .filter_map(|k| k.try_into().ok())
        .collect();
    surface.control(|c| c.keep_rendered(nodes));
}

/// Whether `view` sits in a control (a button, link, tab…) inside its
/// area, or in a view that takes presses: its text then keeps the control's pointer, not the I-beam.
fn in_control(view: &NshView) -> bool {
    let mut current = Some(view.clone());
    while let Some(v) = current {
        let s = v.state();
        if s.props().selectable_view {
            return false;
        }
        // A role, or a press handler on a row the app built itself.
        if s.props().accessibility.role.is_control()
            || [EventKind::Press, EventKind::LongPress, EventKind::PressDown]
                .iter()
                .any(|&k| s.events.contains(k))
        {
            return true;
        }
        drop(s);
        current = v.parent_view();
    }
    false
}

/// Whether a view between text `view` and its area (the area included)
/// sets a cursor: as CSS inherits `cursor`, the texts inside show it, not
/// the I-beam.
pub(crate) fn cursor_above(view: &NshView) -> bool {
    let mut current = view.parent_view();
    while let Some(v) = current {
        let s = v.state();
        if s.style().cursor != nsh_core::Cursor::Auto {
            return true;
        }
        if s.props().selectable_view {
            return false;
        }
        drop(s);
        current = v.parent_view();
    }
    false
}
