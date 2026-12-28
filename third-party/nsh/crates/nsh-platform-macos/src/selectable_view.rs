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
        Direction, KeptRows, Movement, SelectionDocument, SelectionModel, SelectionTexts,
        TextPosition, TextTree, autoscroll_step, list_texts,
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
    /// Each text's selection hit box in the area's coordinates.
    hit_frames: Vec<Bounds<Points>>,
    /// The list marker beside each text (`selection::marker_of`).
    markers: Vec<Option<String>>,
    /// Every line the area shows, when it mounts only those in view.
    document: Option<SelectionDocument>,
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

    fn hit_frame(&self, i: usize) -> Bounds<Points> {
        self.hit_frames[i]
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

    fn document(&self) -> Option<SelectionDocument> {
        self.document.clone()
    }

    fn document_line(&self, i: usize) -> Option<u32> {
        self.views[i].state().props().document_line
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

#[cfg(test)]
static COLLECT_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Lists the texts of `area`'s subtree (`selection::list_texts`, as the
/// core lists a list item's).
fn collect(area: &NshView) -> Texts {
    #[cfg(test)]
    COLLECT_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut texts = Texts {
        document: area.state().props().selection_document.clone(),
        ..Texts::default()
    };
    for listed in list_texts(&Views, area) {
        texts.views.push(listed.view);
        texts.contents.push(listed.text);
        texts
            .origins
            .push(((listed.origin.x.0, listed.origin.y.0), listed.zoom));
        texts.frames.push(listed.frame);
        texts.hit_frames.push(listed.hit_frame);
        texts.markers.push(listed.marker);
    }
    texts
}

/// The views of a window, as `selection::list_texts` walks them.
struct Views;

impl TextTree for Views {
    type View = NshView;

    fn hidden(&self, view: &NshView) -> bool {
        // A view animating out is no longer in the area: its text would go
        // with no batch to list the texts again.
        view.is_hidden() || view.state().live.as_ref().is_some_and(|l| l.dying())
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

    fn selection_margins(&self, view: &NshView) -> (Points, Points) {
        view.state().props().selection_margins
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
    /// Collected text geometry cached across drag events until a batch or
    /// autoscroll invalidates it.
    cached_texts: Option<Texts>,
}

impl Active {
    fn new(area: &NshView) -> Self {
        Self {
            area: area.weak(),
            model: SelectionModel::new(),
            shown: Vec::new(),
            dragging: Cell::new(false),
            over_press: false,
            pointer: Cell::new(None),
            kept: KeptRows::default(),
            reported: Selected::default(),
            cached_texts: None,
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
                self.shown.push(view.weak());
            }
        }
    }

    /// Clears every text's part.
    fn hide(&mut self, surface: &Surface) {
        self.cached_texts = None;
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
            let owned;
            let texts = match active.cached_texts.as_ref() {
                Some(cached) => cached,
                None => {
                    owned = collect(&area);
                    &owned
                }
            };
            let text = active.model.text(texts);
            let dragging = !text.is_empty() && active.dragging.get();
            Selected {
                text,
                start: active.model.start_offset(texts),
                bounds: active.model.selected_bounds(texts),
                ends: active.model.ends(texts),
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

    /// The selectable view last pressed.
    pub(crate) fn view(&self) -> Option<NshView> {
        self.active.borrow().as_ref().and_then(Active::area)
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
    active.cached_texts = Some(texts);
    drop(selection_slot);
    report(surface);
}

/// Drops any cached hit-test geometry for an active drag selection (for
/// example after a native wheel, trackpad, or momentum scroll moved a
/// scrollable ancestor without a mount batch).
pub(crate) fn invalidate_cache(surface: &Surface) {
    if let Some(active) = surface.selection.area.active.borrow_mut().as_mut() {
        active.cached_texts = None;
    }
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
    let cached = surface
        .selection
        .area
        .active
        .borrow_mut()
        .as_mut()
        .and_then(|a| a.cached_texts.take());
    let texts = cached.unwrap_or_else(|| collect(area));
    let mut slot = surface.selection.area.active.borrow_mut();
    let Some(active) = slot.as_mut() else {
        return;
    };
    let changed = active.model.drag(&texts, point(Points(lx), Points(ly)));
    if changed {
        active.show(surface, &texts);
    }
    if active.dragging.get() {
        active.cached_texts = Some(texts);
    }
    drop(slot);
    if changed {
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
        .borrow_mut()
        .as_mut()
        .is_some_and(|a| {
            a.pointer.set(None);
            a.cached_texts = None;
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
    let focus_index = {
        let active = surface.selection.area.active.borrow();
        let active = active.as_ref()?;
        let focus = active.model.focus()?;
        if let Some(cached) = active.cached_texts.as_ref() {
            return cached.views.get(focus.text).cloned();
        }
        focus.text
    };
    collect(area).views.get(focus_index).cloned()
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
    invalidate_cache(surface);
    extend(surface, &area, x, y);
    true
}

/// The batch is applied, with new content, texts added or gone, or geometry
/// changed: the texts of the area that has a selection are listed again. The
/// selection of an area the batch took out (`gone`) ends with it.
pub(crate) fn end_batch(surface: &Surface, gone: impl Fn(&NshView) -> bool) {
    let mut slot = surface.selection.area.active.borrow_mut();
    let Some(active) = slot.as_mut() else {
        return;
    };
    active.cached_texts = None;
    let Some(area) = active.area() else {
        // The area is gone.
        active.hide(surface);
        *slot = None;
        return;
    };
    if gone(&area) || !area.state().props().selectable_view {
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
    if active.dragging.get() {
        active.cached_texts = Some(texts);
    }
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

#[cfg(test)]
mod tests {
    use std::{
        rc::Rc,
        sync::{Arc, Mutex, MutexGuard},
        time::Instant,
    };

    use nsh_core::{
        AttributedText, Bounds, Color, LayoutAnimation, LayoutCurve, LayoutTransition, MountBatch,
        MountItem, Point, Points, ROOT_ID, ResolvedTextStyle, Size, TextEngine, ViewKind,
        ViewProps, ViewStyle,
    };
    use nsh_engine::Environment;
    use objc2::MainThreadMarker;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};

    use super::*;

    fn lock_detached() -> MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn mounted_surface(width: f32, height: f32) -> Rc<Surface> {
        // SAFETY: detached view hierarchy confined to the test thread.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let surface = Surface::detached_for_tests(mtm, Environment::default());
        surface.root.set_test_top_shown(true);
        let frame = CGRect::new(CGPoint::ZERO, CGSize::new(width as f64, height as f64));
        surface.root.ns().setFrame(frame);
        surface.root.state_mut().frame =
            Bounds::new(Point::default(), Size::new(Points(width), Points(height)));
        surface
    }

    fn frame_item(id: u32, x: f32, y: f32, w: f32, h: f32) -> MountItem {
        MountItem::Frame {
            id,
            frame: Bounds::new(
                Point::new(Points(x), Points(y)),
                Size::new(Points(w), Points(h)),
            ),
        }
    }

    fn apply_batch(surface: &Rc<Surface>, batch: &MountBatch) {
        let mut state = crate::text::RasterState::default();
        let rasters = crate::text::prerender(batch, 2.0, &mut state);
        {
            let mut mounter = surface.mounter.borrow_mut();
            mounter.rasters = rasters;
            mounter.begin_batch(&batch.items);
            for item in &batch.items {
                mounter.apply(surface, item);
            }
            mounter.end_batch(surface);
        }
        surface.revisit();
    }

    fn make_row_text(
        engine: &crate::text::CoreTextEngine,
        id: u32,
        label: &str,
        width: f32,
    ) -> MountItem {
        let mut text = AttributedText::default();
        text.push(
            label,
            ResolvedTextStyle {
                font_size: Points(14.0),
                line_height: Points(20.0),
                ..ResolvedTextStyle::default()
            },
        );
        let text = Arc::new(text);
        let prepared = engine.prepare(&text);
        let size = engine.measure(&prepared, Some(Points(width)));
        let layout = engine.layout(&prepared, size);
        MountItem::Text {
            id,
            text,
            layout,
            content: Bounds::new(Point::default(), size),
        }
    }

    /// Native wheel / trackpad / momentum scrolling while a drag selection is
    /// held moves scrolled children without a mount batch; `cached_texts` must
    /// invalidate immediately so the next `extend()` hit-tests the updated
    /// scroll offsets.
    #[test]
    fn native_scroll_invalidates_cached_drag_hit_test_geometry() {
        let _lock = lock_detached();
        let engine = crate::text::CoreTextEngine::default();
        let surface = mounted_surface(300.0, 120.0);

        const AREA: u32 = 100;
        const SCROLL: u32 = 101;
        const ROW_BASE: u32 = 200;

        let mut area_props = Box::<ViewProps>::default();
        area_props.selectable_view = true;

        let mut items = vec![
            MountItem::Create {
                id: AREA,
                kind: ViewKind::View,
            },
            frame_item(AREA, 0.0, 0.0, 300.0, 120.0),
            MountItem::ViewProps {
                id: AREA,
                props: area_props,
            },
            MountItem::Insert {
                parent: ROOT_ID,
                child: AREA,
                before: None,
            },
            MountItem::Create {
                id: SCROLL,
                kind: ViewKind::Scroll,
            },
            frame_item(SCROLL, 0.0, 0.0, 300.0, 120.0),
            MountItem::ScrollConfig {
                id: SCROLL,
                horizontal: false,
                scrollbar_visible: false,
                replaced: false,
                scroll_value: None,
                pull_value: None,
                keyboard_dismiss: Default::default(),
                mirrored: false,
            },
            MountItem::ScrollContent {
                id: SCROLL,
                size: Size::new(Points(300.0), Points(400.0)),
            },
            MountItem::Insert {
                parent: AREA,
                child: SCROLL,
                before: None,
            },
        ];
        for i in 0..10u32 {
            let id = ROW_BASE + i;
            items.push(MountItem::Create {
                id,
                kind: ViewKind::Text,
            });
            items.push(frame_item(id, 0.0, (i * 40) as f32, 300.0, 32.0));
            items.push(MountItem::Insert {
                parent: SCROLL,
                child: id,
                before: None,
            });
            items.push(make_row_text(
                &engine,
                id,
                &format!("row {i} sample text"),
                300.0,
            ));
        }
        apply_batch(&surface, &MountBatch { items });

        let area = surface.mounter.borrow().views.get(&AREA).unwrap().clone();
        let scroll = surface.mounter.borrow().views.get(&SCROLL).unwrap().clone();

        // Start drag on row 0 and drag past slop to row 1 (viewport y = 50).
        down(&surface, &area, 1.0, 10.0, 1, false, false);
        assert!(drag(&surface, &area, 80.0, 40.0, 80.0, 50.0));
        {
            let slot = surface.selection.area.active.borrow();
            let active = slot.as_ref().expect("active area selection");
            let cached = active
                .cached_texts
                .as_ref()
                .expect("drag should populate cached_texts");
            let selected = active.model.text(cached);
            assert!(selected.contains("row 0"), "expected row 0 in `{selected}`");
            assert!(selected.contains("row 1"), "expected row 1 in `{selected}`");
            assert!(
                !selected.contains("row 4"),
                "unexpected row 4 before scroll in `{selected}`"
            );
        }

        // Scroll natively by +120 pt (3 rows) with no mount batch while dragging.
        crate::scroll::scroll_by(&surface, &scroll, 0.0, 120.0);
        {
            let slot = surface.selection.area.active.borrow();
            let active = slot.as_ref().expect("active area selection");
            assert!(
                active.cached_texts.is_none(),
                "native scroll must invalidate cached_texts immediately"
            );
        }

        // Dragging at the same viewport y = 50 now hits content y = 170 (row 4).
        assert!(drag(&surface, &area, 60.0, 40.0, 80.0, 50.0));
        {
            let slot = surface.selection.area.active.borrow();
            let active = slot.as_ref().expect("active area selection");
            let cached = active
                .cached_texts
                .as_ref()
                .expect("drag after scroll should repopulate cached_texts");
            let selected = active.model.text(cached);
            assert!(
                selected.contains("row 4"),
                "after scrolling +120pt, viewport y=50 must select through row 4, got `{selected}`"
            );
        }
    }

    /// What is selected in a view a batch takes out goes as the batch ends,
    /// though the view is freed frames later, deleted once JS lets go of it
    /// or still animates out: a text alone, one that goes with the area
    /// around it, and one whose row leaves an area. Another row that goes, or
    /// a move, keeps it.
    #[test]
    fn a_view_taken_out_leaves_nothing_selected() {
        let _lock = lock_detached();
        let engine = crate::text::CoreTextEngine::default();
        const AREA: u32 = 100;
        const ROW: u32 = 101;
        const TEXT: u32 = 102;
        const OTHER_ROW: u32 = 103;
        const OTHER_TEXT: u32 = 104;
        let delete = |ids: &[u32]| -> Vec<MountItem> {
            ids.iter().map(|&id| MountItem::Delete { id }).collect()
        };
        let remove = |id| vec![MountItem::Remove { id }];
        let fade = |mut items: Vec<MountItem>| {
            items.insert(
                0,
                MountItem::LayoutAnimation(LayoutAnimation {
                    delete: Some(LayoutTransition::new(LayoutCurve::Linear, 1000.0)),
                    ..Default::default()
                }),
            );
            items
        };
        for (in_area, out) in [
            (false, delete(&[TEXT, ROW])),
            (false, remove(ROW)),
            (false, fade(delete(&[TEXT, ROW]))),
            (true, delete(&[TEXT, ROW])),
            (true, fade(delete(&[TEXT, ROW]))),
            (true, delete(&[TEXT, ROW, AREA])),
            (true, remove(AREA)),
        ] {
            let surface = mounted_surface(300.0, 120.0);
            let mut area_props = Box::<ViewProps>::default();
            area_props.selectable_view = in_area;
            let mut items = vec![
                MountItem::Create {
                    id: AREA,
                    kind: ViewKind::View,
                },
                frame_item(AREA, 0.0, 0.0, 300.0, 120.0),
                MountItem::ViewProps {
                    id: AREA,
                    props: area_props,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: AREA,
                    before: None,
                },
            ];
            for (row, id, y) in [(ROW, TEXT, 0.0), (OTHER_ROW, OTHER_TEXT, 40.0)] {
                items.extend([
                    MountItem::Create {
                        id: row,
                        kind: ViewKind::View,
                    },
                    frame_item(row, 0.0, y, 300.0, 40.0),
                    MountItem::Insert {
                        parent: AREA,
                        child: row,
                        before: None,
                    },
                    MountItem::Create {
                        id,
                        kind: ViewKind::Text,
                    },
                    frame_item(id, 0.0, 0.0, 300.0, 32.0),
                    MountItem::Insert {
                        parent: row,
                        child: id,
                        before: None,
                    },
                ]);
                let mut item = make_row_text(&engine, id, "selected words", 300.0);
                if let MountItem::Text { text, .. } = &mut item {
                    Arc::make_mut(text).selectable = (!in_area).then_some(true);
                }
                items.push(item);
            }
            apply_batch(&surface, &MountBatch { items });

            let view = |id: u32| surface.mounter.borrow().views[&id].clone();
            if in_area {
                down(&surface, &view(AREA), 1.0, 10.0, 3, false, false);
            } else {
                crate::text::selection_down(
                    &surface,
                    Some(&view(TEXT)),
                    1.0,
                    10.0,
                    3,
                    false,
                    false,
                );
            }
            let selected = || crate::text::selection_text(&surface);
            assert_eq!(selected().as_deref(), Some("selected words"));

            let mut kept = delete(&[OTHER_TEXT, OTHER_ROW]);
            kept.extend(remove(ROW));
            kept.push(MountItem::Insert {
                parent: AREA,
                child: ROW,
                before: None,
            });
            apply_batch(&surface, &MountBatch { items: kept });
            assert_eq!(selected().as_deref(), Some("selected words"));

            // Held, as the views waiting to be freed are.
            let held = [AREA, ROW, TEXT].map(view);
            let case = format!("area {in_area}, {out:?}");
            apply_batch(&surface, &MountBatch { items: out });
            assert_eq!(selected(), None, "{case}");
            assert!(!crate::text::can_copy(&surface), "{case}");
            drop(held);
        }
    }

    #[test]
    #[ignore = "drag-selection timing benchmark"]
    fn bench_area_drag_selection() {
        use std::sync::atomic::Ordering;
        let _lock = lock_detached();
        let engine = crate::text::CoreTextEngine::default();

        for rows in [200u32, 500u32] {
            let surface = mounted_surface(400.0, 600.0);
            const AREA: u32 = 1000;
            const SCROLL: u32 = 1001;
            const ROW_BASE: u32 = 2000;

            let mut area_props = Box::<ViewProps>::default();
            area_props.selectable_view = true;
            let mut events = nsh_core::EventMask::default();
            events.set(EventKind::SelectionChange, true);

            let mut items = vec![
                MountItem::Create {
                    id: AREA,
                    kind: ViewKind::View,
                },
                frame_item(AREA, 0.0, 0.0, 400.0, 600.0),
                MountItem::ViewProps {
                    id: AREA,
                    props: area_props,
                },
                MountItem::Events { id: AREA, events },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: AREA,
                    before: None,
                },
                MountItem::Create {
                    id: SCROLL,
                    kind: ViewKind::Scroll,
                },
                frame_item(SCROLL, 0.0, 0.0, 400.0, 600.0),
                MountItem::ScrollConfig {
                    id: SCROLL,
                    horizontal: false,
                    scrollbar_visible: false,
                    replaced: false,
                    scroll_value: None,
                    pull_value: None,
                    keyboard_dismiss: Default::default(),
                    mirrored: false,
                },
                MountItem::ScrollContent {
                    id: SCROLL,
                    size: Size::new(Points(400.0), Points((rows * 56) as f32)),
                },
                MountItem::Insert {
                    parent: AREA,
                    child: SCROLL,
                    before: None,
                },
            ];
            for i in 0..rows {
                let id = ROW_BASE + i;
                items.push(MountItem::Create {
                    id,
                    kind: ViewKind::Text,
                });
                items.push(frame_item(id, 0.0, (i * 56) as f32, 380.0, 50.0));
                if i % 2 == 1 {
                    let mut style = Box::<ViewStyle>::default();
                    style.background_color = Color::rgba(255, 255, 255, 255);
                    items.push(MountItem::ViewStyle { id, style });
                }
                items.push(MountItem::Insert {
                    parent: SCROLL,
                    child: id,
                    before: None,
                });
                items.push(make_row_text(
                    &engine,
                    id,
                    &format!(
                        "Turn {i}: Inspecting timeline rendering performance across a long multi-line conversation row with realistic wrapping text."
                    ),
                    380.0,
                ));
            }
            apply_batch(&surface, &MountBatch { items });

            let area = surface.mounter.borrow().views.get(&AREA).unwrap().clone();
            let row_views: Vec<NshView> = {
                let mounter = surface.mounter.borrow();
                (0..rows)
                    .map(|i| mounter.views.get(&(ROW_BASE + i)).unwrap().clone())
                    .collect()
            };

            let flush_content_layers = |views: &[NshView]| {
                for v in views {
                    if let Some(layer) = v.shown_layer() {
                        if v.is_leaf_layer() {
                            layer.displayIfNeeded();
                        } else if let Some(subs) = unsafe { layer.sublayers() } {
                            for sub in subs.iter() {
                                sub.displayIfNeeded();
                            }
                        }
                    }
                }
            };
            flush_content_layers(&row_views);

            // Warm-up sweep so CoreText layout caches are populated.
            down(&surface, &area, 12.0, 12.0, 1, false, false);
            for step in 0..10 {
                let y = 24.0 + (step as f32) * 55.0;
                drag(&surface, &area, 80.0, y - 12.0, 92.0, y);
                flush_content_layers(&row_views);
            }
            up(&surface);
            flush_content_layers(&row_views);

            crate::text::DRAW_COUNT.store(0, Ordering::Relaxed);
            COLLECT_COUNT.store(0, Ordering::Relaxed);
            let mut step_ms = Vec::with_capacity(60);
            down(&surface, &area, 12.0, 12.0, 1, false, false);
            for step in 0..60 {
                let pos = if step < 30 { step } else { 59 - step };
                let y = 24.0 + (pos as f32) * 18.0;
                let x = 30.0 + ((step * 23) % 320) as f32;
                let t0 = Instant::now();
                drag(&surface, &area, x - 12.0, y - 12.0, x, y);
                flush_content_layers(&row_views);
                step_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
            up(&surface);

            let draws = crate::text::DRAW_COUNT.load(Ordering::Relaxed);
            let collects = COLLECT_COUNT.load(Ordering::Relaxed);
            let total_ms: f64 = step_ms.iter().sum();
            let mean_ms = total_ms / step_ms.len() as f64;
            let mut sorted = step_ms.clone();
            sorted.sort_by(|a, b| a.total_cmp(b));
            let p95_ms = sorted[(sorted.len() * 95 / 100).min(sorted.len() - 1)];
            let max_ms = *sorted.last().unwrap();
            eprintln!(
                "bench_area_drag_selection ({rows} rows, 60 steps): total={total_ms:.2}ms mean={mean_ms:.3}ms p95={p95_ms:.3}ms max={max_ms:.3}ms text_draws={draws} collect_walks={collects}"
            );
        }
    }
}
