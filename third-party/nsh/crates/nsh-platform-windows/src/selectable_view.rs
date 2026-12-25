//! Selectable views (`View`'s `selectable`, a view whose
//! `ViewProps::selectable_view` is set): one selection across the texts of
//! the area's subtree, from text to text in document order, as a browser
//! selects across the elements of a page. The model is
//! [`nsh_core::selection`]; this module lists the texts of an area
//! ([`Texts`]: their frames through the views' frames, transforms and
//! scroll offsets, hit-testing on their layouts), feeds the model the
//! mouse's presses and drags and hands each text the part to highlight
//! ([`crate::text::DrawnText::area_range`]).
//!
//! An area inside another is part of the outer one. Texts outside areas
//! keep their own selection ([`crate::text`]); texts in an area never run
//! theirs. One selection exists at a time across the surfaces of the
//! thread, a single text's or an area's: the area last pressed is current
//! (Ctrl+A selects all of it even before anything is selected), a press
//! outside it ends it. While the mouse selects past an edge of the scroll
//! view around the area, that scroll view scrolls ([`autoscroll`]).

use std::{
    cell::RefCell,
    ops::Range,
    rc::{Rc, Weak},
    sync::Arc,
};

use nsh_core::{
    AttributedText, Bounds, EventKind, EventPayload, NodeId, PayloadValue, Point, Points,
    geometry::point,
    selection::{
        KeptRows, SelectionDocument, SelectionModel, SelectionTexts, autoscroll_step, marker_of,
        reading_order, reorder,
    },
};

use crate::{
    geom::{Mat4, rect},
    input::{KeyEvent, PointerKind},
    surface::Surface,
    view::{ItemPointer, NshView},
};

/// How far (points) the mouse moves before a drag selects, as on single
/// texts.
const SELECT_SLOP: f32 = 3.0;
/// The same over a press target (a link, `onPress`).
const SELECT_SLOP_PRESS: f32 = 10.0;
/// How often (ms) autoscroll scrolls while the mouse is near or past an
/// edge.
const AUTOSCROLL_TICK: u64 = 16;

/// The texts of an area, in document order (depth first, children bottom
/// to top), as the model sees them: coordinates are the area's.
struct Texts {
    views: Vec<NshView>,
    texts: Vec<Arc<AttributedText>>,
    /// Content boxes in the area's coordinates.
    frames: Vec<Bounds<Points>>,
    /// Each text view's transform to the area.
    to_area: Vec<Mat4>,
    /// The list marker beside each text (`selection::marker_of`).
    markers: Vec<Option<String>>,
    /// The last text left out (`selectable={false}`) while listing, its
    /// content and frame: maybe the marker of the next.
    chrome: Option<(String, Bounds<Points>)>,
    /// Every line the area shows, when it mounts only those in view.
    document: Option<SelectionDocument>,
}

#[cfg(test)]
thread_local! {
    static COLLECT_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Texts {
    /// The texts of `area` (none when it is not attached or hidden).
    fn of(area: &NshView) -> Texts {
        #[cfg(test)]
        COLLECT_COUNT.with(|n| n.set(n.get() + 1));
        let mut texts = Texts {
            views: Vec::new(),
            texts: Vec::new(),
            frames: Vec::new(),
            to_area: Vec::new(),
            markers: Vec::new(),
            chrome: None,
            document: area.state().props.selection_document.clone(),
        };
        let visible = area.attached() && {
            let s = area.state();
            !s.style.hidden && !s.concealed
        };
        if visible {
            texts.collect(area, Mat4::IDENTITY);
        }
        texts
    }

    fn collect(&mut self, view: &NshView, parent_to_area: Mat4) {
        // In reading order: a virtual list's recycled cells are mounted
        // in no particular order.
        let start = self.views.len();
        let parent_simple = {
            let ps = view.state();
            ps.scroll.is_none() && ps.live.is_none()
        };
        let parent_pure = parent_to_area.is_pure_translation();
        let mut runs = Vec::new();
        view.with_children(|children| {
            let track_runs = children.len() > 1;
            if track_runs {
                runs.reserve(children.len());
            }
            for child in children {
                let (frame, child_to_area, text) = {
                    let cs = child.state();
                    if cs.style.hidden || cs.concealed {
                        continue;
                    }
                    let frame = cs.frame;
                    let child_to_area = if parent_simple && parent_pure && cs.transform().is_none()
                    {
                        let mut m = parent_to_area;
                        m.m[3][0] += frame.origin.x.0 + cs.shift.0;
                        m.m[3][1] += frame.origin.y.0 + cs.shift.1;
                        m
                    } else {
                        let local = view.state().child_matrix(&cs);
                        if parent_pure && local.is_pure_translation() {
                            let mut m = parent_to_area;
                            m.m[3][0] += local.m[3][0];
                            m.m[3][1] += local.m[3][1];
                            m
                        } else {
                            local.then(&parent_to_area)
                        }
                    };
                    let text = cs.text.as_ref().map(|d| (d.text.clone(), d.content));
                    (frame, child_to_area, text)
                };
                let from = self.views.len();
                if let Some((text, content)) = text {
                    self.add(child, text, content, child_to_area);
                }
                self.collect(child, child_to_area);
                if track_runs {
                    runs.push((frame, from..self.views.len()));
                }
            }
        });
        if runs.len() > 1
            && let Some(order) = reading_order(&runs)
        {
            reorder(&mut self.views, start, &order);
            reorder(&mut self.texts, start, &order);
            reorder(&mut self.frames, start, &order);
            reorder(&mut self.to_area, start, &order);
            reorder(&mut self.markers, start, &order);
        }
    }

    /// Adds `view` when it is text that takes part.
    fn add(
        &mut self,
        view: &NshView,
        text: Arc<AttributedText>,
        content: Bounds<Points>,
        to_area: Mat4,
    ) {
        let Some(frame) = Self::bounds_in_area(&to_area, content) else {
            return;
        };
        if !takes_part(&text) {
            // A list marker, maybe: the next text's copy starts with it.
            self.chrome = (!text.text.trim().is_empty()).then(|| (text.text.to_string(), frame));
            return;
        }
        self.markers
            .push(marker_of(self.chrome.take().as_ref(), frame));
        self.views.push(view.clone());
        self.texts.push(text);
        self.frames.push(frame);
        self.to_area.push(to_area);
    }

    /// `content` (a view's coordinates) in the area's: the bounds of its
    /// corners.
    fn bounds_in_area(to_area: &Mat4, content: Bounds<Points>) -> Option<Bounds<Points>> {
        let (x, y) = (content.origin.x.0, content.origin.y.0);
        let (w, h) = (content.size.width.0, content.size.height.0);
        if to_area.is_pure_translation() && w >= 0.0 && h >= 0.0 {
            return Some(rect(x + to_area.m[3][0], y + to_area.m[3][1], w, h));
        }
        let (bx, by, bw, bh) = to_area.bounds(x, y, w, h)?;
        Some(rect(bx, by, bw, bh))
    }
}

impl SelectionTexts for Texts {
    fn len(&self) -> usize {
        self.views.len()
    }

    fn content(&self, i: usize) -> &str {
        &self.texts[i].text
    }

    fn copied(&self, i: usize, range: std::ops::Range<u32>) -> String {
        self.texts[i].copied_text(range)
    }

    fn attributed(&self, i: usize) -> Option<&AttributedText> {
        Some(&self.texts[i])
    }

    fn frame(&self, i: usize) -> Bounds<Points> {
        self.frames[i]
    }

    fn offset_at(&self, i: usize, p: Point<Points>) -> u32 {
        let to_area = &self.to_area[i];
        let local = if to_area.is_pure_translation() {
            Some((p.x.0 - to_area.m[3][0], p.y.0 - to_area.m[3][1]))
        } else {
            to_area.unproject(p.x.0, p.y.0)
        };
        let Some((x, y)) = local else { return 0 };
        crate::text::caret_at(&self.views[i].state(), x, y).unwrap_or(0)
    }

    fn key(&self, i: usize) -> u64 {
        u64::from(self.views[i].id())
    }

    fn continues(&self, i: usize) -> bool {
        self.views[i].state().props.continues_text
    }

    fn document(&self) -> Option<SelectionDocument> {
        self.document.clone()
    }

    fn document_line(&self, i: usize) -> Option<u32> {
        self.views[i].state().props.document_line
    }

    fn marker(&self, i: usize) -> Option<&str> {
        self.markers[i].as_deref()
    }

    fn range_bounds(&self, i: usize, range: Range<u32>) -> Option<Bounds<Points>> {
        let local = crate::text::range_bounds(&self.views[i].state(), range.start, range.end)?;
        Self::bounds_in_area(&self.to_area[i], local)
    }
}

/// Whether text takes part in the area around it.
fn takes_part(text: &AttributedText) -> bool {
    text.selectable != Some(false)
}

/// The area `view` is in (itself included): the outermost one.
pub(crate) fn area_of(view: &NshView) -> Option<NshView> {
    let mut area = None;
    let mut at = Some(view.clone());
    while let Some(v) = at {
        if v.state().props.selectable_view {
            area = Some(v.clone());
        }
        at = v.parent_view();
    }
    area
}

/// The area a mouse press on `view` selects in: `view` is in one and is
/// neither a text field nor text that is `selectable={false}`.
pub(crate) fn target(view: &NshView) -> Option<NshView> {
    {
        let s = view.state();
        if s.kind == nsh_core::ViewKind::Input
            || s.text.as_ref().is_some_and(|d| !takes_part(&d.text))
        {
            return None;
        }
    }
    area_of(view)
}

/// Whether `view` is text that takes part in an area (the I-beam).
pub(crate) fn is_area_text(view: &NshView) -> bool {
    let part = view
        .state()
        .text
        .as_ref()
        .is_some_and(|d| takes_part(&d.text));
    part && area_of(view).is_some() && !in_control(view)
}

/// The current area: its selection and the mouse's press on it.
struct Current {
    surface: u64,
    area: NshView,
    model: SelectionModel,
    /// The texts that show a highlight.
    highlighted: Vec<NshView>,
    /// Where the button went down (area coordinates), while it is down.
    down: Option<(f32, f32)>,
    /// The pressed button moved far enough to select.
    dragging: bool,
    /// The press began over a press target (links, `onPress`).
    over_press: bool,
    /// Where the pressed mouse last was (root coordinates).
    last: Option<(f32, f32)>,
    /// An autoscroll tick is pending.
    autoscrolling: bool,
    /// The virtual list rows its ends are in, kept rendered.
    kept: KeptRows,
    /// The selected text and its box last reported to the area's
    /// `onSelectionChange`.
    reported: Selected,
    /// Collected text geometry cached across drag events until a batch,
    /// native scroll, animation, or pointer release invalidates it.
    cached_texts: Option<Texts>,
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

impl Current {
    fn new(surface: u64, area: NshView) -> Current {
        Current {
            surface,
            area,
            model: SelectionModel::new(),
            highlighted: Vec::new(),
            down: None,
            dragging: false,
            over_press: false,
            last: None,
            autoscrolling: false,
            kept: KeptRows::default(),
            reported: Selected::default(),
            cached_texts: None,
        }
    }

    /// Hands each text its part of the selection.
    fn apply(&mut self, texts: &Texts) {
        if let Some(nodes) = self.kept.changed(&self.model) {
            keep_rendered(self.surface, nodes);
        }
        let ranges = self.model.ranges(texts);
        let mut highlighted = Vec::with_capacity(ranges.len());
        for (i, range) in ranges {
            let view = &texts.views[i];
            set_range(view, Some((range.start, range.end)));
            highlighted.push(view.clone());
        }
        let previous = std::mem::replace(&mut self.highlighted, highlighted);
        if previous.is_empty() {
            return;
        }
        if previous.len().saturating_mul(self.highlighted.len()) <= 64 {
            for view in previous {
                if !self.highlighted.contains(&view) {
                    set_range(&view, None);
                }
            }
        } else {
            let active: rustc_hash::FxHashSet<usize> =
                self.highlighted.iter().map(NshView::ptr_id).collect();
            for view in previous {
                if !active.contains(&view.ptr_id()) {
                    set_range(&view, None);
                }
            }
        }
    }

    /// Takes the highlights away.
    fn unhighlight(&mut self) {
        self.cached_texts = None;
        if let Some(nodes) = self.kept.release() {
            keep_rendered(self.surface, nodes);
        }
        for view in self.highlighted.drain(..) {
            set_range(&view, None);
        }
    }
}

/// Keeps the virtual list rows of `nodes` rendered (none: lets go).
fn keep_rendered(surface: u64, nodes: Vec<u64>) {
    if let Some(surface) = Surface::by_key(surface) {
        let nodes = nodes
            .into_iter()
            .filter_map(|k| k.try_into().ok())
            .collect();
        surface.control(|c| c.keep_rendered(nodes));
    }
}

fn set_range(view: &NshView, range: Option<(u32, u32)>) {
    crate::text::set_area_range(view, range);
}

thread_local! {
    /// The area last pressed or selected in. Taken out while it is worked
    /// on, so nothing called meanwhile (a redraw, a menu's message loop)
    /// finds it borrowed.
    static CURRENT: RefCell<Option<Current>> = const { RefCell::new(None) };
}

/// A Copy or Select All of the app's menu for an area: acts on that area,
/// as its own menu does; true when handled.
pub(crate) fn menu_role(
    surface: &Surface,
    area: &NshView,
    role: nsh_core::desktop::MenuRole,
) -> bool {
    use nsh_core::desktop::MenuRole;
    if !area.attached() {
        return false;
    }
    match role {
        MenuRole::Copy => {
            copy(surface.key(), Some(area));
            true
        }
        MenuRole::SelectAll => {
            select_all(surface.key(), area);
            true
        }
        _ => false,
    }
}

/// The current area of `surface`, taken out (put it back with
/// [`put`]).
fn take(surface: u64, area: Option<&NshView>) -> Option<Current> {
    let current = CURRENT.take()?;
    if current.surface == surface && area.is_none_or(|a| *a == current.area) {
        Some(current)
    } else {
        CURRENT.set(Some(current));
        None
    }
}

fn put(current: Current, should_report: bool) {
    let surface = current.surface;
    // Something made another current meanwhile: that one stays.
    let mut current = Some(current);
    CURRENT.with_borrow_mut(|c| {
        if c.is_none() {
            *c = current.take();
        }
    });
    match current {
        Some(lost) => end(lost),
        None if should_report => report(surface),
        None => {}
    }
}

/// Ends `current`'s selection: its highlights go, and an area that
/// reported a selected text (and is still there) reports `""`.
fn end(mut current: Current) {
    current.unhighlight();
    if current.reported != Selected::default() && current.area.attached() {
        let id = current.area.state().id;
        if let Some(surface) = Surface::by_key(current.surface) {
            send(&surface, id, Selected::default());
        }
    }
}

/// Reports the current area's selected text to its `onSelectionChange`
/// when it changed, or its box moved (after it is put back: the handler
/// may change what is shown).
fn report(surface: u64) {
    let Some(mut current) = take(surface, None) else {
        return;
    };
    let (id, listens) = {
        let s = current.area.state();
        (s.id, s.events.contains(EventKind::SelectionChange))
    };
    let mut change = None;
    if listens {
        let selected = if current.model.is_empty() {
            Selected::default()
        } else {
            let owned;
            let texts = match current.cached_texts.as_ref() {
                Some(cached) => cached,
                None => {
                    owned = Texts::of(&current.area);
                    &owned
                }
            };
            let text = current.model.text(texts);
            let dragging = !text.is_empty() && current.dragging;
            Selected {
                text,
                start: current.model.start_offset(texts),
                bounds: current.model.selected_bounds(texts),
                ends: current.model.ends(texts),
                dragging,
            }
        };
        if selected != current.reported {
            current.reported.clone_from(&selected);
            change = Some(selected);
        }
    }
    CURRENT.set(Some(current));
    if let Some(selected) = change
        && let Some(surface) = Surface::by_key(surface)
    {
        send(&surface, id, selected);
    }
}

/// Sends `onSelectionChange` with `selected` to view `id`.
fn send(surface: &Surface, id: NodeId, selected: Selected) {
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

/// `ref.selectAll()` on `view` (`Command::SelectAll`): selects every text
/// of the selectable view `view` is or is inside, as Ctrl+A does.
pub(crate) fn select_in(surface: &Surface, view: &NshView) {
    if let Some(area) = area_of(view) {
        select_all(surface.key(), &area);
    }
}

/// `ref.clearSelection()` on `view` (`Command::ClearSelection`): ends the
/// current area's selection when the area is `view`, inside it or around
/// it.
pub(crate) fn clear_in(view: &NshView) {
    let within = |inner: &NshView, outer: &NshView| {
        let mut at = Some(inner.clone());
        while let Some(v) = at {
            if &v == outer {
                return true;
            }
            at = v.parent_view();
        }
        false
    };
    let hit = CURRENT.with_borrow(|current| {
        current
            .as_ref()
            .is_some_and(|c| within(&c.area, view) || within(view, &c.area))
    });
    if hit {
        clear();
    }
}

/// Ends the current area's selection (a single text was selected).
pub(crate) fn clear() {
    if let Some(current) = CURRENT.take() {
        end(current);
    }
}

pub(crate) fn clear_surface(surface: &Surface) {
    if let Some(current) = take(surface.key(), None) {
        end(current);
    }
}

/// Drops any TLS area selection owned by `surface_key` when that surface
/// stops or drops so its view cannot outlive the surface.
pub(crate) fn clear_for(surface_key: u64) {
    let removed = CURRENT
        .try_with(|c| {
            let mut slot = c.borrow_mut();
            if slot.as_ref().is_some_and(|cur| cur.surface == surface_key) {
                slot.take()
            } else {
                None
            }
        })
        .ok()
        .flatten();
    if let Some(mut current) = removed {
        current.unhighlight();
    }
}

/// Drops the cached drag hit-test geometry for `surface` (on native scroll,
/// animation/transition geometry changes, or standalone mount mutations).
pub(crate) fn invalidate_cache(surface: u64) {
    let _ = CURRENT.try_with(|slot| {
        if let Ok(mut guard) = slot.try_borrow_mut()
            && let Some(current) = guard.as_mut()
            && current.surface == surface
        {
            current.cached_texts = None;
        }
    });
}

/// The batch is applied: the selection follows new content when `dirty`,
/// and ends with its area.
pub(crate) fn end_batch(surface: &Rc<Surface>, dirty: bool) {
    if !dirty {
        return;
    }
    let Some(mut current) = take(surface.key(), None) else {
        return;
    };
    current.cached_texts = None;
    let gone = !current.area.attached() || !current.area.state().props.selectable_view;
    if gone {
        end(current);
        return;
    }
    if current.model.is_empty() && !current.dragging && current.down.is_none() {
        put(current, false);
        return;
    }
    let texts = Texts::of(&current.area);
    current.model.texts_changed(&texts);
    current.apply(&texts);
    if current.down.is_some() {
        current.cached_texts = Some(texts);
    }
    put(current, true);
}

/// A press anywhere in the window at `(x, y)` (root coordinates), before
/// the views get it: ends the area's selection when the press is outside
/// it, in another window, or on a modal above it.
pub(crate) fn window_pressed(surface: &Surface, x: f32, y: f32) {
    let Some(current) = take(surface.key(), None) else {
        return;
    };
    let inside = crate::navigation::in_input_scope(surface, &current.area)
        && current
            .area
            .to_root()
            .and_then(|m| m.unproject(x, y))
            .is_some_and(|(lx, ly)| {
                let s = current.area.state();
                lx >= 0.0 && ly >= 0.0 && lx < s.frame.size.width.0 && ly < s.frame.size.height.0
            });
    if inside {
        put(current, false);
    } else {
        end(current);
    }
}

/// Whether a press at `(x, y)` (`area`'s coordinates) on `target` falls on
/// a press target: a view between it and the area with press listeners,
/// or a link of its text.
fn over_press(area: &NshView, target: &NshView, x: f32, y: f32) -> bool {
    let press = [EventKind::Press, EventKind::LongPress, EventKind::PressDown];
    let link = area
        .to_root()
        .and_then(|m| m.map(x, y))
        .and_then(|(rx, ry)| target.to_root()?.unproject(rx, ry))
        .is_some_and(|(tx, ty)| {
            let s = target.state();
            let Some(drawn) = &s.text else { return false };
            crate::text::char_at(&s, tx, ty)
                .and_then(|i| drawn.text.link_at(i))
                .is_some_and(|l| press.iter().any(|&k| l.events.contains(k)))
        });
    if link {
        return true;
    }
    let mut at = Some(target.clone());
    while let Some(v) = at {
        if press.iter().any(|&k| v.state().events.contains(k)) {
            return true;
        }
        if v == *area {
            break;
        }
        at = v.parent_view();
    }
    false
}

/// A mouse event on `area` (area coordinates), pressed on `target` (the
/// view under the press); true when handled. A press over a link or a
/// view with press listeners is left to them (false) and only selects once
/// dragged past a larger slop.
pub(crate) fn pointer(
    surface: &Rc<Surface>,
    area: &NshView,
    target: &NshView,
    event: &ItemPointer,
) -> bool {
    let key = surface.key();
    let at = point(Points(event.x), Points(event.y));
    match event.kind {
        PointerKind::Down => {
            let mut current = match CURRENT.take() {
                Some(c) if c.surface == key && c.area == *area => c,
                other => {
                    if let Some(other) = other {
                        end(other);
                    }
                    Current::new(key, area.clone())
                }
            };
            crate::text::clear_selected();
            current.down = Some((event.x, event.y));
            current.last = None;
            current.over_press = over_press(area, target, event.x, event.y);
            let clicks = event.clicks.max(1);
            let extend = event.modifiers.shift;
            // A click only places the anchor; words, paragraphs and Shift
            // select at once.
            current.dragging = clicks > 1 || extend;
            current.cached_texts = None;
            let texts = Texts::of(area);
            // Content may have changed while the selection was empty and idle.
            let changed = current.model.texts_changed(&texts);
            if current.model.press(&texts, at, clicks, extend) || changed {
                current.apply(&texts);
            }
            current.cached_texts = Some(texts);
            let handled = !current.over_press;
            put(current, true);
            handled
        }
        PointerKind::Move => {
            let Some(mut current) = take(key, Some(area)) else {
                return false;
            };
            let Some((x0, y0)) = current.down else {
                put(current, false);
                return false;
            };
            let mut started_drag = false;
            if !current.dragging {
                let slop = if current.over_press {
                    SELECT_SLOP_PRESS
                } else {
                    SELECT_SLOP
                };
                if (event.x - x0).hypot(event.y - y0) <= slop {
                    put(current, false);
                    return false;
                }
                current.dragging = true;
                started_drag = true;
            }
            let texts = current
                .cached_texts
                .take()
                .unwrap_or_else(|| Texts::of(area));
            let changed = started_drag && current.model.texts_changed(&texts);
            if current.model.drag(&texts, at) || changed {
                current.apply(&texts);
            }
            current.last = area.to_root().and_then(|m| m.map(event.x, event.y));
            let focus = current
                .model
                .focus()
                .and_then(|f| texts.views.get(f.text).cloned());
            current.cached_texts = Some(texts);
            let past = current
                .last
                .and_then(|(x, y)| past_edge(area, focus, x, y))
                .is_some();
            if past && !current.autoscrolling {
                current.autoscrolling = true;
                schedule(Rc::downgrade(surface));
            }
            put(current, changed);
            true
        }
        PointerKind::Up | PointerKind::Cancel => {
            let Some(mut current) = take(key, Some(area)) else {
                return false;
            };
            current.last = None;
            let handled =
                current.down.take().is_some() && std::mem::replace(&mut current.dragging, false);
            // Keep `cached_texts` alive for the final `dragging: false`
            // report, then drop it so idle selections hold no geometry.
            put(current, handled);
            invalidate_cache(key);
            handled
        }
        PointerKind::Leave => false,
    }
}

// --- Autoscroll ---------------------------------------------------------------------

/// The innermost scroll view around the selection's focus that can still
/// move toward where the pointer at `(x, y)` (root coordinates) is near or
/// past its edge, and its step per tick ([`autoscroll_step`]): one inside
/// `area` (a wide table's horizontal scroll), then those around it. Without
/// a focus, from `area` out.
fn past_edge(
    area: &NshView,
    focus: Option<NshView>,
    x: f32,
    y: f32,
) -> Option<(NshView, f32, f32)> {
    let mut at = Some(focus.unwrap_or_else(|| area.clone()));
    while let Some(v) = at {
        let horizontal = v.state().scroll.as_ref().map(|s| s.horizontal);
        if let Some(horizontal) = horizontal {
            let (px, py) = past_edges(&v, x, y);
            let (dx, dy) = if horizontal { (px, 0.0) } else { (0.0, py) };
            if (dx, dy) != (0.0, 0.0) && crate::scroll::can_scroll(&v, dx, dy) {
                return Some((v, dx, dy));
            }
        }
        at = v.parent_view();
    }
    None
}

/// The autoscroll step per tick for `(x, y)` (root coordinates) near or
/// past the edges of `view` ([`autoscroll_step`]: negative toward the top
/// or left, 0 away from them).
fn past_edges(view: &NshView, x: f32, y: f32) -> (f32, f32) {
    let bounds = view.to_root().and_then(|m| {
        let s = view.state();
        m.bounds(0.0, 0.0, s.frame.size.width.0, s.frame.size.height.0)
    });
    let Some((bx, by, bw, bh)) = bounds else {
        return (0.0, 0.0);
    };
    (
        autoscroll_step(Points(x - bx), Points(bw)).0,
        autoscroll_step(Points(y - by), Points(bh)).0,
    )
}

fn schedule(surface: Weak<Surface>) {
    crate::input::after_ms(AUTOSCROLL_TICK, move || autoscroll(surface));
}

/// One autoscroll tick: while the mouse is held past an edge of a scroll
/// view around the selection's focus or area, it scrolls and the selection
/// follows the mouse over the content that moved in; it stops on release or
/// back inside.
fn autoscroll(surface: Weak<Surface>) {
    let Some(strong) = surface.upgrade() else {
        return;
    };
    let Some(mut current) = take(strong.key(), None) else {
        return;
    };
    let held = current.down.is_some() && current.dragging;
    let Some((x, y)) = current.last.filter(|_| held) else {
        current.autoscrolling = false;
        put(current, false);
        return;
    };
    let area = current.area.clone();
    let focus = current
        .model
        .focus()
        .and_then(|f| Texts::of(&area).views.get(f.text).cloned());
    let scrolled = past_edge(&area, focus, x, y).is_some_and(|(view, dx, dy)| {
        // A mouse wheel's scroll: clamped, settles when it stops.
        crate::scroll::wheel(&strong, &view, dx, dy);
        true
    });
    if !scrolled {
        current.autoscrolling = false;
        put(current, false);
        return;
    }
    current.cached_texts = None;
    if let Some((ax, ay)) = area.to_root().and_then(|m| m.unproject(x, y)) {
        let texts = Texts::of(&area);
        if current.model.drag(&texts, point(Points(ax), Points(ay))) {
            current.apply(&texts);
        }
        current.cached_texts = Some(texts);
    }
    put(current, true);
    schedule(surface);
}

/// Copies the selection of `area`, if it is current and has one: its text
/// and, with bold, italic or links, its HTML (`SelectionModel::html`).
fn copy(surface: u64, area: Option<&NshView>) {
    let Some(current) = take(surface, area) else {
        return;
    };
    let copied = (!current.model.is_empty()).then(|| {
        let owned;
        let texts = match current.cached_texts.as_ref() {
            Some(cached) => cached,
            None => {
                owned = Texts::of(&current.area);
                &owned
            }
        };
        (current.model.text(texts), current.model.html(texts))
    });
    put(current, false);
    // A selection of hidden characters only copies nothing.
    if let Some((text, html)) = copied.filter(|(t, _)| !t.is_empty()) {
        crate::system::set_clipboard_item(
            Surface::by_key(surface).map_or_else(Default::default, |s| s.hwnd()),
            &text,
            html.as_deref(),
        );
    }
}

/// The selected text of `area`, if it is current and has a selection.
fn selected_text(surface: u64, area: Option<&NshView>) -> Option<String> {
    let current = take(surface, area)?;
    let text = (!current.model.is_empty()).then(|| {
        let owned;
        let texts = match current.cached_texts.as_ref() {
            Some(cached) => cached,
            None => {
                owned = Texts::of(&current.area);
                &owned
            }
        };
        current.model.text(texts)
    });
    // A selection of hidden characters only copies nothing.
    let text = text.filter(|t| !t.is_empty());
    put(current, false);
    text
}

/// Selects every text of `area`, which becomes current.
fn select_all(surface: u64, area: &NshView) {
    let mut current = match CURRENT.take() {
        Some(c) if c.surface == surface && c.area == *area => c,
        other => {
            if let Some(other) = other {
                end(other);
            }
            Current::new(surface, area.clone())
        }
    };
    crate::text::clear_selected();
    current.cached_texts = None;
    let texts = Texts::of(area);
    if current.model.select_all(&texts) {
        current.apply(&texts);
    }
    put(current, true);
}

/// The app's items of `area`'s context menu (`contextMenu`): Copy and Select
/// All act on that area; an app's action reports its id as the root's `Menu`.
fn context_items(area: &NshView, selected: bool, out: &mut Vec<crate::chrome::LocalItem>) {
    use nsh_core::desktop::{MenuItem, MenuRole};

    use crate::chrome::LocalItem;
    let Some(menu) = area.state().props.context_menu.clone() else {
        return;
    };
    for item in menu.iter() {
        match item {
            MenuItem::Action(action) => {
                let id = action.id;
                let role = action.role;
                let target = area.clone();
                out.push(LocalItem::Item {
                    role,
                    label: action.label.clone(),
                    enabled: action.enabled && (role != Some(MenuRole::Copy) || selected),
                    action: Rc::new(move |s| {
                        if role.is_some_and(|role| menu_role(s, &target, role)) {
                            return;
                        }
                        if id != 0 {
                            s.event(
                                nsh_core::ROOT_ID,
                                EventKind::Menu,
                                EventPayload::Map(vec![("id", PayloadValue::Number(id as f64))]),
                            );
                        }
                    }),
                });
            }
            MenuItem::Separator => out.push(LocalItem::Separator),
            MenuItem::Submenu { .. } => {}
        }
    }
}

/// A right click in `area`: the app's `contextMenu` when set (no system
/// items merged; an empty menu opens nothing), else Copy (its selection)
/// and Select All.
pub(crate) fn context_menu(surface: &Rc<Surface>, area: &NshView) {
    use nsh_core::desktop::MenuRole;

    use crate::chrome::LocalItem;
    let context = area.state().props.context_menu.clone();
    let key = surface.key();
    let selected = selected_text(key, Some(area)).is_some_and(|t| !t.is_empty());
    if let Some(menu) = context {
        if menu.is_empty() {
            return;
        }
        let mut items = Vec::new();
        context_items(area, selected, &mut items);
        crate::chrome::popup_actions(surface, items);
        return;
    }
    let (copied, all) = (area.clone(), area.clone());
    let items = vec![
        LocalItem::Item {
            role: Some(MenuRole::Copy),
            label: String::new(),
            enabled: selected,
            action: Rc::new(move |s| {
                copy(s.key(), Some(&copied));
            }),
        },
        LocalItem::Item {
            role: Some(MenuRole::SelectAll),
            label: String::new(),
            enabled: true,
            action: Rc::new(move |s| select_all(s.key(), &all)),
        },
    ];
    crate::chrome::popup_actions(surface, items);
}

/// True when the current area of `surface`'s active window and modal scope
/// has a selection, which [`key`] copies. Only looks: nothing is taken out
/// or reported.
pub(crate) fn has_selection(surface: &Surface) -> bool {
    CURRENT.with_borrow(|c| {
        c.as_ref().is_some_and(|c| {
            c.surface == surface.key()
                && !c.model.is_empty()
                && crate::navigation::in_input_scope(surface, &c.area)
        })
    })
}

/// Keys for the current area's selection (Ctrl+C / Ctrl+Insert, Ctrl+A,
/// Escape); true when handled.
pub(crate) fn key(surface: &Rc<Surface>, event: &KeyEvent) -> bool {
    const VK_A: u16 = 0x41;
    const VK_C: u16 = 0x43;
    const VK_INSERT: u16 = 0x2D;
    const VK_ESCAPE: u16 = 0x1B;
    if !event.down {
        return false;
    }
    let key = surface.key();
    let Some((area, empty)) = CURRENT.with_borrow(|c| {
        c.as_ref()
            .filter(|c| c.surface == key)
            .map(|c| (c.area.clone(), c.model.is_empty()))
    }) else {
        return false;
    };
    if !crate::navigation::in_input_scope(surface, &area) {
        return false;
    }
    let ctrl = event.modifiers.ctrl
        && !event.modifiers.alt
        && !event.modifiers.shift
        && !event.modifiers.meta;
    // Unmatched Ctrl+Shift+C is routed here by keymap::key for terminal-style copy.
    let copy_c = event.modifiers.ctrl && !event.modifiers.alt && !event.modifiers.meta;
    let plain = !event.modifiers.ctrl
        && !event.modifiers.alt
        && !event.modifiers.shift
        && !event.modifiers.meta;
    match event.vk {
        VK_C if copy_c && !empty => {
            copy(key, Some(&area));
        }
        VK_INSERT if ctrl && !empty => {
            copy(key, Some(&area));
        }
        VK_A if ctrl => select_all(key, &area),
        VK_ESCAPE if plain && !empty => {
            if let Some(mut current) = take(key, Some(&area)) {
                if current.model.clear() {
                    current.unhighlight();
                }
                put(current, true);
            }
        }
        _ => return false,
    }
    true
}

/// Whether `view` sits in a control (a button, link, tab…) inside its
/// area, or in a view that takes presses: its text then keeps the control's pointer, not the I-beam.
fn in_control(view: &NshView) -> bool {
    let mut current = Some(view.clone());
    while let Some(v) = current {
        let s = v.state();
        if s.props.selectable_view {
            return false;
        }
        // A role, or a press handler on a row the app built itself.
        if s.props.accessibility.role.is_control()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_surface_clears_only_its_tls_area_selection() {
        std::thread::spawn(|| {
            let s1 = Surface::new(Default::default());
            let s2 = Surface::new(Default::default());
            let area1 = NshView::new(201, nsh_core::ViewKind::View);
            let area2 = NshView::new(202, nsh_core::ViewKind::View);

            CURRENT.set(Some(Current::new(s1.key(), area1.clone())));
            assert!(CURRENT.with_borrow(|c| {
                c.as_ref()
                    .is_some_and(|cur| cur.surface == s1.key() && cur.area == area1)
            }));

            // Dropping a sibling surface leaves s1's selection alone.
            drop(s2);
            assert!(CURRENT.with_borrow(|c| {
                c.as_ref()
                    .is_some_and(|cur| cur.surface == s1.key() && cur.area == area1)
            }));

            // Dropping s1 releases its strong NshView from TLS CURRENT.
            drop(s1);
            assert!(CURRENT.with_borrow(|c| c.is_none()));

            let s3 = Surface::new(Default::default());
            CURRENT.set(Some(Current::new(s3.key(), area2.clone())));
            drop(s3);
            assert!(CURRENT.with_borrow(|c| c.is_none()));
        })
        .join()
        .expect("isolated selectable_view teardown thread panicked");
    }

    #[test]
    fn area_selection_keys_and_presses_stay_scoped_to_window_and_modal() {
        std::thread::spawn(|| {
            use nsh_core::{ModalAnimation, ModalConfig, TextLayout, ViewKind};

            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();
            let _ = crate::app_window::tests::open_test_window(surface, 7, None);
            let _ = crate::app_window::tests::open_test_window(surface, 8, None);
            let win7 = crate::app_window::root_view(surface, 7).unwrap();

            let area = NshView::new(70, ViewKind::View);
            area.state_mut().props.selectable_view = true;
            area.state_mut().frame = rect(10.0, 10.0, 120.0, 40.0);
            area.insert_before(&win7, None);

            let text = NshView::new(71, ViewKind::Text);
            text.state_mut().frame = rect(0.0, 0.0, 100.0, 20.0);
            text.insert_before(&area, None);
            let content = Arc::new(AttributedText {
                text: "Selected area text".into(),
                ..Default::default()
            });
            crate::text::set(
                &text,
                &content,
                &TextLayout(Arc::new(())),
                rect(0.0, 0.0, 100.0, 20.0),
            );

            let key_down = |vk: u16, ctrl: bool| KeyEvent {
                vk,
                down: true,
                repeat: false,
                modifiers: crate::input::Modifiers {
                    ctrl,
                    ..Default::default()
                },
                scan: 0,
                extended: false,
                sys: false,
                translated: false,
                time: None,
            };
            let range = || text.state().text.as_ref().unwrap().area_range.get();
            let full_len = content.text.encode_utf16().count() as u32;

            // 1. Even with an empty current area (e.g. after clicking in window 7),
            //    Ctrl+A in window 8 must not select window 7's area.
            CURRENT.set(Some(Current::new(surface.key(), area.clone())));
            {
                let _win8 = crate::app_window::enter(surface, 8);
                assert!(!has_selection(surface));
                assert!(!key(surface, &key_down(0x41, true))); // Ctrl+A
                assert_eq!(range(), None);
            }

            // 2. With an active selection in window 7, keys in window 8 must not act on it.
            select_all(surface.key(), &area);
            assert_eq!(range(), Some((0, full_len)));
            {
                let _win8 = crate::app_window::enter(surface, 8);
                assert!(!has_selection(surface));
                assert!(!key(surface, &key_down(0x1B, false))); // Escape
                assert!(!key(surface, &key_down(0x41, true))); // Ctrl+A
                assert!(!key(surface, &key_down(0x43, true))); // Ctrl+C
                assert_eq!(range(), Some((0, full_len)));
            }

            // 3. Keys inside a modal over window 7 must not act on the area behind it,
            //    and clicking the modal at overlapping coordinates clears the obscured area.
            let modal = NshView::new(72, ViewKind::Modal);
            modal.state_mut().frame = rect(0.0, 0.0, 400.0, 300.0);
            crate::navigation::modal_config(
                surface,
                &modal,
                &ModalConfig {
                    window: 7,
                    animation: ModalAnimation::None,
                    ..Default::default()
                },
            );
            crate::navigation::present(surface, &modal);
            {
                let _win7 = crate::app_window::enter(surface, 7);
                assert!(!has_selection(surface));
                assert!(!key(surface, &key_down(0x1B, false))); // Escape
                assert!(!key(surface, &key_down(0x41, true))); // Ctrl+A
                assert!(!key(surface, &key_down(0x43, true))); // Ctrl+C
                assert_eq!(range(), Some((0, full_len)));

                window_pressed(surface, 20.0, 20.0);
                assert_eq!(range(), None);
                assert!(CURRENT.with_borrow(|c| c.is_none()));

                // A selectable area inside the modal itself still works normally.
                let modal_area = NshView::new(73, ViewKind::View);
                modal_area.state_mut().props.selectable_view = true;
                modal_area.state_mut().frame = rect(10.0, 10.0, 120.0, 40.0);
                modal_area.insert_before(&modal, None);
                let modal_text = NshView::new(74, ViewKind::Text);
                modal_text.state_mut().frame = rect(0.0, 0.0, 100.0, 20.0);
                modal_text.insert_before(&modal_area, None);
                crate::text::set(
                    &modal_text,
                    &content,
                    &TextLayout(Arc::new(())),
                    rect(0.0, 0.0, 100.0, 20.0),
                );
                select_all(surface.key(), &modal_area);
                assert!(has_selection(surface));
                window_pressed(surface, 20.0, 20.0);
                assert_eq!(
                    modal_text.state().text.as_ref().unwrap().area_range.get(),
                    Some((0, full_len))
                );
                assert!(key(surface, &key_down(0x1B, false)));
                assert_eq!(
                    modal_text.state().text.as_ref().unwrap().area_range.get(),
                    None
                );
            }
            crate::navigation::dismiss(surface, &modal);

            // 4. Back in window 7 with no modal: inside press keeps it, overlapping press in window 8 ends it.
            select_all(surface.key(), &area);
            {
                let _win7 = crate::app_window::enter(surface, 7);
                assert!(has_selection(surface));
                window_pressed(surface, 20.0, 20.0);
                assert_eq!(range(), Some((0, full_len)));
            }
            {
                let _win8 = crate::app_window::enter(surface, 8);
                window_pressed(surface, 20.0, 20.0);
                assert_eq!(range(), None);
                assert!(CURRENT.with_borrow(|c| c.is_none()));
            }

            // 5. In window 7, modified shortcuts pass through while plain Escape / Ctrl+A work.
            select_all(surface.key(), &area);
            {
                let _win7 = crate::app_window::enter(surface, 7);
                let with_mods = |vk: u16, modifiers: crate::input::Modifiers| KeyEvent {
                    vk,
                    down: true,
                    repeat: false,
                    modifiers,
                    scan: 0,
                    extended: false,
                    sys: false,
                    translated: false,
                    time: None,
                };
                let ctrl_shift = crate::input::Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Default::default()
                };
                let ctrl_alt = crate::input::Modifiers {
                    ctrl: true,
                    alt: true,
                    ..Default::default()
                };
                let ctrl_meta = crate::input::Modifiers {
                    ctrl: true,
                    meta: true,
                    ..Default::default()
                };
                let shift_only = crate::input::Modifiers {
                    shift: true,
                    ..Default::default()
                };
                assert!(!key(surface, &with_mods(0x41, ctrl_shift))); // Ctrl+Shift+A
                assert!(!key(surface, &with_mods(0x2D, ctrl_shift))); // Ctrl+Shift+Insert
                assert!(!key(surface, &with_mods(0x41, ctrl_meta))); // Ctrl+Win+A
                assert!(!key(surface, &with_mods(0x43, ctrl_meta))); // Ctrl+Win+C
                assert!(!key(surface, &with_mods(0x43, ctrl_alt))); // Ctrl+Alt+C (AltGr)
                assert!(!key(surface, &with_mods(0x1B, shift_only))); // Shift+Escape
                assert!(!key(surface, &key_down(0x1B, true))); // Ctrl+Escape
                assert_eq!(range(), Some((0, full_len)));
                // Unmatched Ctrl+Shift+C still copies the active selection (keymap.rs contract).
                assert!(key(surface, &with_mods(0x43, ctrl_shift)));

                assert!(key(surface, &key_down(0x1B, false)));
                assert_eq!(range(), None);
                assert!(!key(surface, &with_mods(0x41, ctrl_shift))); // Ctrl+Shift+A when empty
                assert_eq!(range(), None);
                assert!(key(surface, &key_down(0x41, true)));
                assert_eq!(range(), Some((0, full_len)));
            }

            drop(app);
        })
        .join()
        .expect("isolated selectable_view scoping thread panicked");
    }

    #[test]
    fn past_edge_prefers_nested_horizontal_scroll_then_falls_back_to_outer_vertical() {
        use nsh_core::ViewKind;

        let surface = Surface::new(Default::default());
        let outer = NshView::new(301, ViewKind::Scroll);
        outer.state_mut().frame = rect(0.0, 0.0, 400.0, 200.0);
        outer.insert_before(&surface.root, None);
        crate::scroll::config(&surface, &outer, false, false, false, false);
        crate::scroll::content(
            &surface,
            &outer,
            nsh_core::geometry::size(Points(400.0), Points(800.0)),
        );

        let area = NshView::new(302, ViewKind::View);
        area.state_mut().props.selectable_view = true;
        area.state_mut().frame = rect(0.0, 0.0, 400.0, 600.0);
        area.insert_before(&outer, None);

        let table_scroll = NshView::new(303, ViewKind::Scroll);
        table_scroll.state_mut().frame = rect(0.0, 20.0, 200.0, 100.0);
        table_scroll.insert_before(&area, None);
        crate::scroll::config(&surface, &table_scroll, true, false, false, false);
        crate::scroll::content(
            &surface,
            &table_scroll,
            nsh_core::geometry::size(Points(600.0), Points(100.0)),
        );

        let cell_text = NshView::new(304, ViewKind::Text);
        cell_text.state_mut().frame = rect(0.0, 0.0, 500.0, 20.0);
        cell_text.insert_before(&table_scroll, None);

        // Pointer past right edge of inner horizontal scroll picks the inner table scroll.
        let (target, dx, dy) = past_edge(&area, Some(cell_text.clone()), 220.0, 50.0)
            .expect("inner horizontal scroll should autoscroll");
        assert_eq!(target.id(), table_scroll.id());
        assert!(dx > 0.0 && dy == 0.0);

        // Pointer past bottom edge of outer vertical scroll (inner is horizontal-only) falls
        // through to the outer vertical scroll.
        let (target, dx, dy) = past_edge(&area, Some(cell_text.clone()), 100.0, 210.0)
            .expect("outer vertical scroll should autoscroll");
        assert_eq!(target.id(), outer.id());
        assert!(dx == 0.0 && dy > 0.0);

        // Once the inner horizontal scroll reaches its right limit, it stops claiming autoscroll.
        crate::scroll::scroll_by(&surface, &table_scroll, 400.0, 0.0);
        assert!(past_edge(&area, Some(cell_text), 220.0, 50.0).is_none());

        // Without a focus view, past_edge still walks from `area` outward to `outer`.
        let (target, dx, dy) =
            past_edge(&area, None, 100.0, 210.0).expect("area fallback should find outer scroll");
        assert_eq!(target.id(), outer.id());
        assert!(dx == 0.0 && dy > 0.0);
    }

    #[test]
    fn end_batch_skips_recollection_when_selection_empty_and_not_dragging() {
        std::thread::spawn(|| {
            use nsh_core::{TextLayout, ViewKind};

            let surface = Surface::new(Default::default());
            let area = NshView::new(401, ViewKind::View);
            area.state_mut().props.selectable_view = true;
            area.state_mut().frame = rect(0.0, 0.0, 200.0, 100.0);
            area.insert_before(&surface.root, None);

            let text = NshView::new(402, ViewKind::Text);
            text.state_mut().frame = rect(0.0, 0.0, 100.0, 20.0);
            text.insert_before(&area, None);
            let content = Arc::new(AttributedText {
                text: "Streaming reply".into(),
                ..Default::default()
            });
            crate::text::set(
                &text,
                &content,
                &TextLayout(Arc::new(())),
                rect(0.0, 0.0, 100.0, 20.0),
            );

            // A single click places a collapsed anchor (is_empty == true, focus == Some, dragging == false).
            let mut current = Current::new(surface.key(), area.clone());
            let texts = Texts::of(&area);
            current
                .model
                .press(&texts, point(Points(10.0), Points(10.0)), 1, false);
            assert!(current.model.is_empty());
            assert!(current.model.focus().is_some());
            assert!(!current.dragging);
            CURRENT.set(Some(current));

            // Remove the anchored text: when empty and not dragging, end_batch skips
            // Texts::of + texts_changed so focus stays intact (non-vacuous proof of early return).
            area.unparent_children(&[text]);
            end_batch(&surface, true);
            assert!(CURRENT.with_borrow(|c| {
                c.as_ref()
                    .is_some_and(|cur| cur.area == area && cur.model.focus().is_some())
            }));

            // While dragging, end_batch MUST still recollect and clear the missing anchored text.
            CURRENT.with_borrow_mut(|c| c.as_mut().unwrap().dragging = true);
            end_batch(&surface, true);
            assert!(CURRENT.with_borrow(|c| {
                c.as_ref()
                    .is_some_and(|cur| cur.area == area && cur.model.focus().is_none())
            }));

            // Detaching the area still clears it even when empty and not dragging.
            CURRENT.with_borrow_mut(|c| c.as_mut().unwrap().dragging = false);
            surface.root.unparent_children(&[area]);
            end_batch(&surface, true);
            assert!(CURRENT.with_borrow(|c| c.is_none()));

            // Reconcile stale collapsed anchor on Shift+Click (insert & delete) and pre-slop drag.
            use nsh_core::{ResolvedTextStyle, TextEngine, TextSpan};
            let engine = crate::text::DWriteTextEngine::new(Arc::from("Segoe UI"));
            let make_text = |id: u32, y: f32, s: &str| {
                let view = NshView::new(id, ViewKind::Text);
                let content = Arc::new(AttributedText {
                    text: s.into(),
                    spans: vec![TextSpan {
                        start: 0,
                        end: s.encode_utf16().count() as u32,
                        style: ResolvedTextStyle {
                            font_size: Points(15.0),
                            ..Default::default()
                        },
                    }],
                    ..Default::default()
                });
                let prepared = engine.prepare(&content);
                let size = engine.measure(&prepared, None);
                let layout = engine.layout(&prepared, size);
                view.state_mut().frame =
                    rect(0.0, y, size.width.0.max(120.0), size.height.0.max(20.0));
                crate::text::set(
                    &view,
                    &content,
                    &layout,
                    Bounds::new(nsh_core::Point::default(), size),
                );
                view
            };
            let ptr = |kind: PointerKind, x: f32, y: f32, shift: bool| ItemPointer {
                kind,
                x,
                y,
                clicks: 1,
                modifiers: crate::input::Modifiers {
                    shift,
                    ..Default::default()
                },
                button: 0,
                pointer: 1,
                touch: false,
                pen: false,
            };

            let area2 = NshView::new(410, ViewKind::View);
            area2.state_mut().props.selectable_view = true;
            area2.state_mut().frame = rect(0.0, 0.0, 300.0, 200.0);
            area2.insert_before(&surface.root, None);

            let text_b = make_text(412, 40.0, "Bravo second line");
            let text_c = make_text(413, 80.0, "Charlie third line");
            text_b.insert_before(&area2, None);
            text_c.insert_before(&area2, None);

            // 1. Click on B (anchor at index 0) -> release -> insert A before B + end_batch
            //    (skipped while idle) -> Shift+Click near end of B must reconcile anchor to B
            //    and select only within B, never pulling in A.
            assert!(pointer(
                &surface,
                &area2,
                &text_b,
                &ptr(PointerKind::Down, 4.0, 48.0, false),
            ));
            let _ = pointer(
                &surface,
                &area2,
                &text_b,
                &ptr(PointerKind::Up, 4.0, 48.0, false),
            );
            let text_a = make_text(411, 0.0, "Alpha inserted before");
            text_a.insert_before(&area2, Some(&text_b));
            end_batch(&surface, true);
            // Still skipped recollection while empty and idle: focus index stays at pre-insert 0.
            assert_eq!(
                CURRENT
                    .with_borrow(|c| c.as_ref().and_then(|cur| cur.model.focus()).map(|f| f.text)),
                Some(0)
            );
            assert!(pointer(
                &surface,
                &area2,
                &text_b,
                &ptr(PointerKind::Down, 200.0, 48.0, true),
            ));
            let _ = pointer(
                &surface,
                &area2,
                &text_b,
                &ptr(PointerKind::Up, 200.0, 48.0, true),
            );
            let sel = selected_text(surface.key(), Some(&area2)).unwrap_or_default();
            assert!(
                sel.contains("Bravo") && !sel.contains("Alpha"),
                "Shift+Click after inserting A before B must stay in B, got: {sel:?}"
            );
            assert_eq!(text_a.state().text.as_ref().unwrap().area_range.get(), None);

            // 2. Click on C (last text, index 2) -> release -> remove C + end_batch (skipped while
            //    idle, leaving out-of-bounds anchor.text == 2 >= texts.len()) -> Shift+Click on A
            //    must clear the deleted anchor rather than selecting across A..B.
            assert!(pointer(
                &surface,
                &area2,
                &text_c,
                &ptr(PointerKind::Down, 200.0, 88.0, false),
            ));
            let _ = pointer(
                &surface,
                &area2,
                &text_c,
                &ptr(PointerKind::Up, 200.0, 88.0, false),
            );
            area2.unparent_children(&[text_c]);
            end_batch(&surface, true);
            assert!(pointer(
                &surface,
                &area2,
                &text_a,
                &ptr(PointerKind::Down, 4.0, 8.0, true),
            ));
            let _ = pointer(
                &surface,
                &area2,
                &text_a,
                &ptr(PointerKind::Up, 4.0, 8.0, true),
            );
            assert_eq!(
                selected_text(surface.key(), Some(&area2)),
                None,
                "Shift+Click after deleting anchored text must not select unrelated text"
            );

            // 3. Pre-slop press down on B (down.is_some(), dragging == false) -> insert D above B
            //    + end_batch -> Move past SELECT_SLOP across B must select only within B.
            area2.unparent_children(&[text_a]);
            assert!(pointer(
                &surface,
                &area2,
                &text_b,
                &ptr(PointerKind::Down, 4.0, 48.0, false),
            ));
            let text_d = make_text(414, 0.0, "Delta inserted pre-slop");
            text_d.insert_before(&area2, Some(&text_b));
            end_batch(&surface, true);
            assert_eq!(
                CURRENT
                    .with_borrow(|c| c.as_ref().and_then(|cur| cur.model.focus()).map(|f| f.text)),
                Some(1),
                "end_batch must still reconcile anchor while mouse is held pre-slop"
            );
            assert!(pointer(
                &surface,
                &area2,
                &text_b,
                &ptr(PointerKind::Move, 200.0, 48.0, false),
            ));
            let _ = pointer(
                &surface,
                &area2,
                &text_b,
                &ptr(PointerKind::Up, 200.0, 48.0, false),
            );
            let sel = selected_text(surface.key(), Some(&area2)).unwrap_or_default();
            assert!(
                sel.contains("Bravo") && !sel.contains("Delta"),
                "pre-slop drag after inserting D before B must stay in B, got: {sel:?}"
            );
            assert_eq!(text_d.state().text.as_ref().unwrap().area_range.get(), None);
        })
        .join()
        .expect("isolated end_batch thread panicked");
    }

    fn apply_batch(surface: &Rc<Surface>, items: Vec<nsh_core::MountItem>) {
        let mut mounter = surface.mounter.borrow_mut();
        mounter.begin_batch();
        for item in &items {
            mounter.apply(surface, item);
        }
        mounter.end_batch(surface);
    }

    fn frame_item(id: u32, x: f32, y: f32, w: f32, h: f32) -> nsh_core::MountItem {
        nsh_core::MountItem::Frame {
            id,
            frame: rect(x, y, w, h),
        }
    }

    fn make_text_item(
        engine: &crate::text::DWriteTextEngine,
        id: u32,
        text: Arc<AttributedText>,
        width: f32,
    ) -> (nsh_core::MountItem, nsh_core::Size<Points>) {
        use nsh_core::TextEngine as _;
        let prepared = engine.prepare(&text);
        let size = engine.measure(&prepared, Some(Points(width)));
        let layout = engine.layout(&prepared, size);
        (
            nsh_core::MountItem::Text {
                id,
                text,
                layout,
                content: Bounds::new(Point::default(), size),
            },
            size,
        )
    }

    fn pointer_event(kind: PointerKind, x: f32, y: f32) -> ItemPointer {
        ItemPointer {
            kind,
            x,
            y,
            clicks: 1,
            modifiers: crate::input::Modifiers::default(),
            button: 0,
            pointer: 1,
            touch: false,
            pen: false,
        }
    }

    fn scroll_config_item(id: u32) -> nsh_core::MountItem {
        nsh_core::MountItem::ScrollConfig {
            id,
            horizontal: false,
            scrollbar_visible: false,
            replaced: false,
            scroll_value: None,
            pull_value: None,
            keyboard_dismiss: Default::default(),
            mirrored: false,
        }
    }

    /// Native wheel / touchpad / programmatic scrolling while a drag selection
    /// is held moves scrolled children without a mount batch; `cached_texts`
    /// must invalidate immediately so the next move hit-tests updated offsets.
    #[test]
    fn native_scroll_invalidates_cached_drag_hit_test_geometry() {
        std::thread::spawn(|| {
            use nsh_core::{Color, MountItem, ResolvedTextStyle, Size, ViewKind, ViewProps};

            let engine = crate::text::DWriteTextEngine::default();
            let surface = Surface::new(Default::default());
            surface.resized((300, 120), 1.0);

            const AREA: u32 = 100;
            const SCROLL: u32 = 101;
            const ROW_BASE: u32 = 200;

            let mut area_props = Box::<ViewProps>::default();
            area_props.selectable_view = true;
            let style = ResolvedTextStyle {
                font_size: Points(14.0),
                line_height: Points(20.0),
                color: Color::BLACK,
                ..ResolvedTextStyle::default()
            };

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
                    parent: nsh_core::ROOT_ID,
                    child: AREA,
                    before: None,
                },
                MountItem::Create {
                    id: SCROLL,
                    kind: ViewKind::Scroll,
                },
                frame_item(SCROLL, 0.0, 0.0, 300.0, 120.0),
                scroll_config_item(SCROLL),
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
                let mut t = AttributedText::default();
                t.push(&format!("row {i} sample text"), style);
                let (ti, _) = make_text_item(&engine, id, Arc::new(t), 300.0);
                items.push(ti);
            }
            apply_batch(&surface, items);

            let area = surface.view(AREA).unwrap();
            let scroll = surface.view(SCROLL).unwrap();
            let first = surface.view(ROW_BASE).unwrap();

            // Start drag on row 0 and drag past slop to row 1 (viewport y = 50).
            assert!(pointer(
                &surface,
                &area,
                &first,
                &pointer_event(PointerKind::Down, 1.0, 10.0)
            ));
            assert!(pointer(
                &surface,
                &area,
                &first,
                &pointer_event(PointerKind::Move, 80.0, 50.0)
            ));
            CURRENT.with_borrow(|slot| {
                let cur = slot.as_ref().expect("active area selection");
                let cached = cur
                    .cached_texts
                    .as_ref()
                    .expect("drag should populate cached_texts");
                let selected = cur.model.text(cached);
                assert!(selected.contains("row 0"), "expected row 0 in `{selected}`");
                assert!(selected.contains("row 1"), "expected row 1 in `{selected}`");
                assert!(
                    !selected.contains("row 4"),
                    "unexpected row 4 before scroll in `{selected}`"
                );
            });

            // Scroll natively by +120 pt (3 rows) with no mount batch while dragging.
            crate::scroll::scroll_by(&surface, &scroll, 0.0, 120.0);
            CURRENT.with_borrow(|slot| {
                let cur = slot.as_ref().expect("active area selection");
                assert!(
                    cur.cached_texts.is_none(),
                    "native scroll must invalidate cached_texts immediately"
                );
            });

            // Dragging at the same viewport y = 50 now hits content y = 170 (row 4).
            assert!(pointer(
                &surface,
                &area,
                &first,
                &pointer_event(PointerKind::Move, 80.0, 50.0)
            ));
            CURRENT.with_borrow(|slot| {
                let cur = slot.as_ref().expect("active area selection");
                let cached = cur
                    .cached_texts
                    .as_ref()
                    .expect("drag after scroll should repopulate cached_texts");
                let selected = cur.model.text(cached);
                assert!(
                    selected.contains("row 4"),
                    "after scrolling +120pt, viewport y=50 must select through row 4, got `{selected}`"
                );
            });

            // Pointer release drops cached_texts.
            assert!(pointer(
                &surface,
                &area,
                &first,
                &pointer_event(PointerKind::Up, 80.0, 50.0)
            ));
            CURRENT.with_borrow(|slot| {
                let cur = slot.as_ref().expect("area selection remains after up");
                assert!(cur.cached_texts.is_none());
            });
            clear();
        })
        .join()
        .expect("native_scroll_invalidates_cached_drag_hit_test_geometry panicked");
    }

    #[test]
    fn non_geometry_mount_batch_preserves_drag_cache_and_geometry_batch_invalidates_it() {
        std::thread::spawn(|| {
            use nsh_core::{
                Color, MountItem, ResolvedTextStyle, Transform, TransformKind, ViewKind, ViewProps,
                ViewStyle,
            };

            let engine = crate::text::DWriteTextEngine::default();
            let surface = Surface::new(Default::default());
            surface.resized((300, 120), 1.0);

            const AREA: u32 = 10;
            const TEXT: u32 = 11;

            let mut area_props = Box::<ViewProps>::default();
            area_props.selectable_view = true;
            let mut t = AttributedText::default();
            t.push(
                "Hello cached drag selection",
                ResolvedTextStyle {
                    font_size: Points(14.0),
                    line_height: Points(20.0),
                    color: Color::BLACK,
                    ..ResolvedTextStyle::default()
                },
            );
            let (text_item, _) = make_text_item(&engine, TEXT, Arc::new(t), 280.0);
            apply_batch(
                &surface,
                vec![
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
                        parent: nsh_core::ROOT_ID,
                        child: AREA,
                        before: None,
                    },
                    MountItem::Create {
                        id: TEXT,
                        kind: ViewKind::Text,
                    },
                    frame_item(TEXT, 10.0, 10.0, 280.0, 30.0),
                    MountItem::Insert {
                        parent: AREA,
                        child: TEXT,
                        before: None,
                    },
                    text_item,
                ],
            );

            let area = surface.view(AREA).unwrap();
            let txt = surface.view(TEXT).unwrap();

            // Begin drag -> cached_texts populated.
            pointer(
                &surface,
                &area,
                &txt,
                &pointer_event(PointerKind::Down, 12.0, 18.0),
            );
            pointer(
                &surface,
                &area,
                &txt,
                &pointer_event(PointerKind::Move, 90.0, 18.0),
            );
            COLLECT_COUNT.with(|n| n.set(0));

            // 1) Pure visual style + unchanged frame + a11y label keep the cache.
            let mut visual_only = Box::<ViewStyle>::default();
            visual_only.opacity = 0.75;
            visual_only.background_color = Color(0xeeee_eeff);
            apply_batch(
                &surface,
                vec![
                    MountItem::ViewStyle {
                        id: TEXT,
                        style: visual_only.clone(),
                    },
                    frame_item(TEXT, 10.0, 10.0, 280.0, 30.0),
                    MountItem::AccessibilityLabel {
                        id: TEXT,
                        label: Some("updated label".into()),
                    },
                ],
            );
            assert_eq!(
                COLLECT_COUNT.with(std::cell::Cell::get),
                0,
                "non-geometry batch must not trigger Texts::of"
            );
            CURRENT.with_borrow(|slot| {
                assert!(
                    slot.as_ref().unwrap().cached_texts.is_some(),
                    "non-geometry batch must keep cached_texts"
                );
            });

            // 2) Transform change in ViewStyle invalidates and re-collects.
            let mut moved_style = visual_only.clone();
            moved_style.transform = Transform::IDENTITY;
            let _ = moved_style.transform.push(TransformKind::TranslateY, 20.0);
            apply_batch(
                &surface,
                vec![MountItem::ViewStyle {
                    id: TEXT,
                    style: moved_style,
                }],
            );
            assert_eq!(
                COLLECT_COUNT.with(std::cell::Cell::get),
                1,
                "transform change must refresh selection texts"
            );

            // 3) Hidden change in ViewStyle invalidates.
            let mut hidden_style = visual_only;
            hidden_style.hidden = true;
            apply_batch(
                &surface,
                vec![MountItem::ViewStyle {
                    id: TEXT,
                    style: hidden_style,
                }],
            );
            assert_eq!(
                COLLECT_COUNT.with(std::cell::Cell::get),
                2,
                "hidden change must refresh selection texts"
            );

            // 4) Release, click without dragging (empty model, not dragging):
            //    subsequent dirty batches must skip Texts::of entirely.
            pointer(
                &surface,
                &area,
                &txt,
                &pointer_event(PointerKind::Up, 90.0, 18.0),
            );
            pointer(
                &surface,
                &area,
                &txt,
                &pointer_event(PointerKind::Down, 12.0, 18.0),
            );
            pointer(
                &surface,
                &area,
                &txt,
                &pointer_event(PointerKind::Up, 12.0, 18.0),
            );
            COLLECT_COUNT.with(|n| n.set(0));
            apply_batch(&surface, vec![frame_item(TEXT, 12.0, 12.0, 280.0, 30.0)]);
            assert_eq!(
                COLLECT_COUNT.with(std::cell::Cell::get),
                0,
                "empty non-dragging area must not walk Texts::of on dirty batch"
            );
            clear();
        })
        .join()
        .expect("non_geometry_mount_batch_preserves_drag_cache panicked");
    }

    #[test]
    fn top_down_collect_matches_root_unproject_under_transforms_and_skips_hidden() {
        std::thread::spawn(|| {
            use nsh_core::{
                Color, MountItem, ResolvedTextStyle, Size, Transform, TransformKind, ViewKind,
                ViewProps, ViewStyle,
            };

            let engine = crate::text::DWriteTextEngine::default();
            let surface = Surface::new(Default::default());
            surface.resized((500, 400), 1.0);

            const AREA: u32 = 10;
            const SCROLL: u32 = 11;
            const TRANSFORMED: u32 = 12;
            const VISIBLE_TEXT: u32 = 13;
            const HIDDEN_WRAP: u32 = 14;
            const HIDDEN_TEXT: u32 = 15;
            const CONCEALED_TEXT: u32 = 16;

            let mut area_props = Box::<ViewProps>::default();
            area_props.selectable_view = true;
            let mut area_style = Box::<ViewStyle>::default();
            area_style.transform = Transform::IDENTITY;
            let _ = area_style.transform.push(TransformKind::TranslateX, 15.0);

            let mut xform_style = Box::<ViewStyle>::default();
            xform_style.transform = Transform::IDENTITY;
            let _ = xform_style.transform.push(TransformKind::TranslateX, 20.0);
            let _ = xform_style.transform.push(TransformKind::Scale, 1.5);
            let _ = xform_style.transform.push(TransformKind::Rotate, 12.0);
            let mut hidden_style = Box::<ViewStyle>::default();
            hidden_style.hidden = true;

            let style = ResolvedTextStyle {
                font_size: Points(14.0),
                line_height: Points(20.0),
                color: Color::BLACK,
                ..ResolvedTextStyle::default()
            };
            let mk = |id, label: &str| {
                let mut t = AttributedText::default();
                t.push(label, style);
                make_text_item(&engine, id, Arc::new(t), 200.0).0
            };

            apply_batch(
                &surface,
                vec![
                    MountItem::Create {
                        id: AREA,
                        kind: ViewKind::View,
                    },
                    frame_item(AREA, 30.0, 25.0, 400.0, 300.0),
                    MountItem::ViewProps {
                        id: AREA,
                        props: area_props,
                    },
                    MountItem::ViewStyle {
                        id: AREA,
                        style: area_style,
                    },
                    MountItem::Insert {
                        parent: nsh_core::ROOT_ID,
                        child: AREA,
                        before: None,
                    },
                    MountItem::Create {
                        id: SCROLL,
                        kind: ViewKind::Scroll,
                    },
                    frame_item(SCROLL, 10.0, 12.0, 360.0, 260.0),
                    scroll_config_item(SCROLL),
                    MountItem::ScrollContent {
                        id: SCROLL,
                        size: Size::new(Points(360.0), Points(600.0)),
                    },
                    MountItem::Insert {
                        parent: AREA,
                        child: SCROLL,
                        before: None,
                    },
                    MountItem::Create {
                        id: TRANSFORMED,
                        kind: ViewKind::View,
                    },
                    frame_item(TRANSFORMED, 14.0, 48.0, 220.0, 60.0),
                    MountItem::ViewStyle {
                        id: TRANSFORMED,
                        style: xform_style,
                    },
                    MountItem::Insert {
                        parent: SCROLL,
                        child: TRANSFORMED,
                        before: None,
                    },
                    MountItem::Create {
                        id: VISIBLE_TEXT,
                        kind: ViewKind::Text,
                    },
                    frame_item(VISIBLE_TEXT, 6.0, 8.0, 200.0, 30.0),
                    MountItem::Insert {
                        parent: TRANSFORMED,
                        child: VISIBLE_TEXT,
                        before: None,
                    },
                    mk(VISIBLE_TEXT, "Transformed visible text"),
                    MountItem::Create {
                        id: HIDDEN_WRAP,
                        kind: ViewKind::View,
                    },
                    frame_item(HIDDEN_WRAP, 0.0, 120.0, 200.0, 40.0),
                    MountItem::ViewStyle {
                        id: HIDDEN_WRAP,
                        style: hidden_style,
                    },
                    MountItem::Insert {
                        parent: SCROLL,
                        child: HIDDEN_WRAP,
                        before: None,
                    },
                    MountItem::Create {
                        id: HIDDEN_TEXT,
                        kind: ViewKind::Text,
                    },
                    frame_item(HIDDEN_TEXT, 0.0, 0.0, 200.0, 30.0),
                    MountItem::Insert {
                        parent: HIDDEN_WRAP,
                        child: HIDDEN_TEXT,
                        before: None,
                    },
                    mk(HIDDEN_TEXT, "Hidden subtree text"),
                    MountItem::Create {
                        id: CONCEALED_TEXT,
                        kind: ViewKind::Text,
                    },
                    frame_item(CONCEALED_TEXT, 0.0, 170.0, 200.0, 30.0),
                    MountItem::Insert {
                        parent: SCROLL,
                        child: CONCEALED_TEXT,
                        before: None,
                    },
                    mk(CONCEALED_TEXT, "Concealed text"),
                ],
            );

            let area = surface.view(AREA).unwrap();
            let scroll = surface.view(SCROLL).unwrap();
            let vis = surface.view(VISIBLE_TEXT).unwrap();
            surface.view(CONCEALED_TEXT).unwrap().state_mut().concealed = true;
            crate::scroll::scroll_by(&surface, &scroll, 0.0, 35.0);

            let texts = Texts::of(&area);
            assert_eq!(texts.len(), 1, "hidden and concealed texts must be skipped");
            assert_eq!(texts.views[0], vis);

            // Compare top-down bounds against reference to_root + area.unproject.
            let area_root = area.to_root().unwrap();
            let vis_root = vis.to_root().unwrap();
            let content = vis.state().text.as_ref().unwrap().content;
            let (x, y) = (content.origin.x.0, content.origin.y.0);
            let (w, h) = (content.size.width.0, content.size.height.0);
            let mut min = (f32::INFINITY, f32::INFINITY);
            let mut max = (f32::NEG_INFINITY, f32::NEG_INFINITY);
            for (cx, cy) in [(x, y), (x + w, y), (x, y + h), (x + w, y + h)] {
                let (rx, ry) = vis_root.map(cx, cy).unwrap();
                let (ax, ay) = area_root.unproject(rx, ry).unwrap();
                min = (min.0.min(ax), min.1.min(ay));
                max = (max.0.max(ax), max.1.max(ay));
            }
            let got = texts.frame(0);
            assert!((got.origin.x.0 - min.0).abs() < 1e-3);
            assert!((got.origin.y.0 - min.1).abs() < 1e-3);
            assert!((got.size.width.0 - (max.0 - min.0)).abs() < 1e-3);
            assert!((got.size.height.0 - (max.1 - min.1)).abs() < 1e-3);

            // Verify offset_at matches reference unproject at multiple probe points.
            for (lx, ly) in [(10.0f32, 10.0), (50.0, 10.0), (110.0, 10.0)] {
                let (rx, ry) = vis_root.map(lx, ly).unwrap();
                let (ax, ay) = area_root.unproject(rx, ry).unwrap();
                let got_off = texts.offset_at(0, point(Points(ax), Points(ay)));
                let expected = crate::text::caret_at(&vis.state(), lx, ly).unwrap_or(0);
                assert_eq!(got_off, expected, "offset mismatch at local ({lx}, {ly})");
            }
        })
        .join()
        .expect("top_down_collect_matches_root_unproject panicked");
    }

    #[test]
    fn partial_drag_selection_matches_whole_frame_pixels_inside_rounded_card() {
        std::thread::spawn(|| {
            use nsh_core::{Color, MountItem, ResolvedTextStyle, Size, ViewKind, ViewProps, ViewStyle};

            let engine = crate::text::DWriteTextEngine::default();
            for scale in [1.0f32, 1.5f32] {
                let size = ((520.0 * scale) as u32, (360.0 * scale) as u32);
                let surface = Surface::new(Default::default());
                surface.resized(size, scale);
                surface.root.state_mut().style.background_color = Color(0x0d11_17ff);

                const AREA: u32 = 300;
                const SCROLL: u32 = 301;
                const CARD: u32 = 302;
                const CODE: u32 = 303;

                let mut code_text = AttributedText::default();
                for line in 0..300u32 {
                    code_text.push(
                        &format!("fn render_line_{line:03}(x: f32, y: f32) -> bool {{ true }}\n"),
                        ResolvedTextStyle {
                            font_size: Points(13.0),
                            line_height: Points(20.0),
                            color: if line % 2 == 0 {
                                Color(0xc9d1_d9ff)
                            } else {
                                Color(0x79c0_ffff)
                            },
                            ..ResolvedTextStyle::default()
                        },
                    );
                }
                let (code_item, code_size) = make_text_item(&engine, CODE, Arc::new(code_text), 440.0);
                let card_h = code_size.height.0 + 32.0;

                let mut area_props = Box::<ViewProps>::default();
                area_props.selectable_view = true;
                let mut card_style = Box::<ViewStyle>::default();
                card_style.background_color = Color(0x161b_22ff);
                card_style.border_radius = Points(12.0);
                card_style.continuous_corners = false;
                card_style.overflow_hidden = true;

                apply_batch(
                    &surface,
                    vec![
                        MountItem::Create {
                            id: AREA,
                            kind: ViewKind::View,
                        },
                        frame_item(AREA, 0.0, 0.0, 520.0, 360.0),
                        MountItem::ViewProps {
                            id: AREA,
                            props: area_props,
                        },
                        MountItem::Insert {
                            parent: nsh_core::ROOT_ID,
                            child: AREA,
                            before: None,
                        },
                        MountItem::Create {
                            id: SCROLL,
                            kind: ViewKind::Scroll,
                        },
                        frame_item(SCROLL, 0.0, 0.0, 520.0, 360.0),
                        scroll_config_item(SCROLL),
                        MountItem::ScrollContent {
                            id: SCROLL,
                            size: Size::new(Points(520.0), Points(card_h + 40.0)),
                        },
                        MountItem::Insert {
                            parent: AREA,
                            child: SCROLL,
                            before: None,
                        },
                        MountItem::Create {
                            id: CARD,
                            kind: ViewKind::View,
                        },
                        frame_item(CARD, 24.0, 20.0, 472.0, card_h),
                        MountItem::ViewStyle {
                            id: CARD,
                            style: card_style,
                        },
                        MountItem::Insert {
                            parent: SCROLL,
                            child: CARD,
                            before: None,
                        },
                        MountItem::Create {
                            id: CODE,
                            kind: ViewKind::Text,
                        },
                        frame_item(CODE, 16.0, 16.0, 440.0, code_size.height.0),
                        MountItem::Insert {
                            parent: CARD,
                            child: CODE,
                            before: None,
                        },
                        code_item,
                    ],
                );

                let area = surface.view(AREA).unwrap();
                let code = surface.view(CODE).unwrap();
                let Ok(mut partial) = crate::render::TestFrameHarness::new(size, scale) else {
                    return;
                };
                let mut reference = crate::render::TestFrameHarness::new(size, scale).unwrap();
                partial.draw_whole(&surface).unwrap();

                let mut check_pixels =
                    |step_name: &str, partial: &mut crate::render::TestFrameHarness, expect_narrow: bool| {
                        crate::text::reset_draw_counts();
                        crate::render::reset_rounded_layers_count();
                        let (drawn_px, whole) = partial.draw_partial(&surface).unwrap();
                        assert!(!whole, "{step_name} (scale={scale}) fell back to whole frame");
                        if expect_narrow {
                            let total_px = u64::from(size.0) * u64::from(size.1);
                            assert!(
                                drawn_px * 100 < total_px * 25,
                                "{step_name} (scale={scale}) damaged too much area: {drawn_px}/{total_px}"
                            );
                            assert_eq!(
                                crate::render::rounded_layers_count(),
                                0,
                                "{step_name} (scale={scale}) interior drag should avoid rounded PushLayer"
                            );
                            assert!(
                                crate::text::lines_drawn_count() < 25,
                                "{step_name} (scale={scale}) drew too many lines: {}",
                                crate::text::lines_drawn_count()
                            );
                        }
                        reference.draw_whole(&surface).unwrap();
                        assert_eq!(
                            partial.read_all().unwrap(),
                            reference.read_all().unwrap(),
                            "{step_name} (scale={scale}) partial pixels differ from whole frame"
                        );
                    };

                // Anchor in the interior of the circular rounded card (line ~4, y=126).
                pointer(&surface, &area, &code, &pointer_event(PointerKind::Down, 80.0, 126.0));
                pointer(&surface, &area, &code, &pointer_event(PointerKind::Move, 220.0, 126.0));
                check_pixels("extend_same_line", &mut partial, true);

                // Extend down one line (line ~5, y=146).
                pointer(&surface, &area, &code, &pointer_event(PointerKind::Move, 260.0, 146.0));
                check_pixels("extend_next_line", &mut partial, true);

                // Contract back to anchor line.
                pointer(&surface, &area, &code, &pointer_event(PointerKind::Move, 140.0, 126.0));
                check_pixels("contract", &mut partial, true);

                // Reverse across anchor to line ~2 (y=86).
                pointer(&surface, &area, &code, &pointer_event(PointerKind::Move, 60.0, 86.0));
                check_pixels("reverse_across_anchor", &mut partial, true);

                // Release & clear selection completely (no stale highlight pixels).
                pointer(&surface, &area, &code, &pointer_event(PointerKind::Up, 60.0, 86.0));
                clear();
                check_pixels("clear_all", &mut partial, false);
            }
        })
        .join()
        .expect("partial_drag_selection_matches_whole_frame_pixels panicked");
    }

    #[test]
    fn partial_drag_with_backgrounds_decorations_and_shadows_matches_whole_frame() {
        std::thread::spawn(|| {
            use nsh_core::{
                Color, DecorationStyle, MountItem, ResolvedTextStyle, Size, TextDecoration,
                TextShadow, ViewKind, ViewProps,
            };

            let engine = crate::text::DWriteTextEngine::default();
            let size = (460u32, 260u32);
            let surface = Surface::new(Default::default());
            surface.resized(size, 1.0);
            surface.root.state_mut().style.background_color = Color(0xffff_ffff);

            const AREA: u32 = 400;
            const SCROLL: u32 = 401;
            const RICH: u32 = 402;

            let mut rich_text = AttributedText {
                shadow: Some(TextShadow {
                    offset_x: Points(1.0),
                    offset_y: Points(2.0),
                    radius: Points(0.0),
                    color: Color(0x0000_0055),
                }),
                ..Default::default()
            };
            for line in 0..80u32 {
                rich_text.push(
                    &format!("Line {line:02} "),
                    ResolvedTextStyle {
                        font_size: Points(14.0),
                        line_height: Points(22.0),
                        color: Color(0x1111_11ff),
                        decoration: TextDecoration {
                            underline: line % 3 == 0,
                            line_through: line % 5 == 0,
                        },
                        decoration_style: if line % 2 == 0 {
                            DecorationStyle::Wavy
                        } else {
                            DecorationStyle::Solid
                        },
                        ..ResolvedTextStyle::default()
                    },
                );
                rich_text.push(
                    "gjpqy badge",
                    ResolvedTextStyle {
                        font_size: Points(14.0),
                        line_height: Points(22.0),
                        color: Color(0x0969_daff),
                        background: Some(nsh_core::TextBackground {
                            color: Color(0xddf4_ffff),
                            radius: Points(4.0),
                            node: line + 1,
                            top: Default::default(),
                            bottom: Default::default(),
                        }),
                        decoration: TextDecoration {
                            underline: true,
                            line_through: false,
                        },
                        decoration_style: DecorationStyle::Double,
                        ..ResolvedTextStyle::default()
                    },
                );
                rich_text.push(
                    " trailing text\n",
                    ResolvedTextStyle {
                        font_size: Points(14.0),
                        line_height: Points(22.0),
                        color: Color(0x2429_2fff),
                        ..ResolvedTextStyle::default()
                    },
                );
            }
            let (rich_item, rich_size) = make_text_item(&engine, RICH, Arc::new(rich_text), 420.0);

            let mut area_props = Box::<ViewProps>::default();
            area_props.selectable_view = true;
            apply_batch(
                &surface,
                vec![
                    MountItem::Create {
                        id: AREA,
                        kind: ViewKind::View,
                    },
                    frame_item(AREA, 0.0, 0.0, 460.0, 260.0),
                    MountItem::ViewProps {
                        id: AREA,
                        props: area_props,
                    },
                    MountItem::Insert {
                        parent: nsh_core::ROOT_ID,
                        child: AREA,
                        before: None,
                    },
                    MountItem::Create {
                        id: SCROLL,
                        kind: ViewKind::Scroll,
                    },
                    frame_item(SCROLL, 0.0, 0.0, 460.0, 260.0),
                    scroll_config_item(SCROLL),
                    MountItem::ScrollContent {
                        id: SCROLL,
                        size: Size::new(Points(460.0), Points(rich_size.height.0 + 40.0)),
                    },
                    MountItem::Insert {
                        parent: AREA,
                        child: SCROLL,
                        before: None,
                    },
                    MountItem::Create {
                        id: RICH,
                        kind: ViewKind::Text,
                    },
                    frame_item(RICH, 20.0, 16.0, 420.0, rich_size.height.0),
                    MountItem::Insert {
                        parent: SCROLL,
                        child: RICH,
                        before: None,
                    },
                    rich_item,
                ],
            );

            let area = surface.view(AREA).unwrap();
            let scroll = surface.view(SCROLL).unwrap();
            let rich = surface.view(RICH).unwrap();
            // Scroll partway down so culled lines exist both above and below the viewport.
            crate::scroll::scroll_by(&surface, &scroll, 0.0, 440.0);

            let Ok(mut partial) = crate::render::TestFrameHarness::new(size, 1.0) else {
                return;
            };
            let mut reference = crate::render::TestFrameHarness::new(size, 1.0).unwrap();
            partial.draw_whole(&surface).unwrap();

            pointer(
                &surface,
                &area,
                &rich,
                &pointer_event(PointerKind::Down, 40.0, 80.0),
            );
            for (x, y) in [
                (180.0f32, 80.0),
                (260.0, 124.0),
                (140.0, 102.0),
                (90.0, 58.0),
            ] {
                pointer(
                    &surface,
                    &area,
                    &rich,
                    &pointer_event(PointerKind::Move, x, y),
                );
                let (_, whole) = partial.draw_partial(&surface).unwrap();
                assert!(!whole);
                reference.draw_whole(&surface).unwrap();
                assert_eq!(
                    partial.read_all().unwrap(),
                    reference.read_all().unwrap(),
                    "rich text partial pixels mismatch at ({x}, {y})"
                );
            }
            pointer(
                &surface,
                &area,
                &rich,
                &pointer_event(PointerKind::Up, 90.0, 58.0),
            );
            clear();
            let _ = partial.draw_partial(&surface).unwrap();
            reference.draw_whole(&surface).unwrap();
            assert_eq!(partial.read_all().unwrap(), reference.read_all().unwrap());
        })
        .join()
        .expect("partial_drag_with_backgrounds_decorations_and_shadows panicked");
    }

    #[test]
    #[ignore = "drag-selection timing benchmark"]
    fn bench_area_drag_selection() {
        use std::time::Instant;

        use nsh_core::{
            Color, EventMask, MountItem, ResolvedTextStyle, Size, ViewKind, ViewProps, ViewStyle,
        };

        let engine = crate::text::DWriteTextEngine::default();
        let plain_style = ResolvedTextStyle {
            font_size: Points(14.0),
            line_height: Points(20.0),
            color: Color(0x1f23_28ff),
            ..ResolvedTextStyle::default()
        };

        // 1) Multi-row scrolled selectable_view (200 & 500 rows, matching macOS PR #6473).
        for rows in [200u32, 500u32] {
            let size = (400u32, 600u32);
            let surface = Surface::new(Default::default());
            surface.resized(size, 1.0);
            surface.root.state_mut().style.background_color = Color(0xffff_ffff);

            const AREA: u32 = 1000;
            const SCROLL: u32 = 1001;
            const ROW_BASE: u32 = 2000;

            let mut area_props = Box::<ViewProps>::default();
            area_props.selectable_view = true;
            let mut events = EventMask::default();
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
                    parent: nsh_core::ROOT_ID,
                    child: AREA,
                    before: None,
                },
                MountItem::Create {
                    id: SCROLL,
                    kind: ViewKind::Scroll,
                },
                frame_item(SCROLL, 0.0, 0.0, 400.0, 600.0),
                scroll_config_item(SCROLL),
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
                    style.background_color = Color(0xf6f8_faff);
                    items.push(MountItem::ViewStyle { id, style });
                }
                items.push(MountItem::Insert {
                    parent: SCROLL,
                    child: id,
                    before: None,
                });
                let mut text = AttributedText::default();
                text.push(
                    &format!(
                        "Turn {i}: Inspecting timeline rendering performance across a long multi-line conversation row with realistic wrapping text."
                    ),
                    plain_style,
                );
                let (text_item, _) = make_text_item(&engine, id, Arc::new(text), 380.0);
                items.push(text_item);
            }
            apply_batch(&surface, items);

            let area = surface.view(AREA).unwrap();
            let first = surface.view(ROW_BASE).unwrap();
            let mut harness = crate::render::TestFrameHarness::new(size, 1.0).unwrap();
            harness.draw_whole(&surface).unwrap();
            let _ = harness.flush_gpu().unwrap();

            // Warm-up sweep.
            pointer(
                &surface,
                &area,
                &first,
                &pointer_event(PointerKind::Down, 12.0, 12.0),
            );
            for step in 0..10 {
                let y = 24.0 + (step as f32) * 55.0;
                pointer(
                    &surface,
                    &area,
                    &first,
                    &pointer_event(PointerKind::Move, 92.0, y),
                );
                let _ = harness.draw_partial(&surface).unwrap();
            }
            pointer(
                &surface,
                &area,
                &first,
                &pointer_event(PointerKind::Up, 92.0, 520.0),
            );
            let _ = harness.draw_partial(&surface).unwrap();
            let _ = harness.flush_gpu().unwrap();

            COLLECT_COUNT.with(|n| n.set(0));
            crate::text::reset_draw_counts();
            crate::render::reset_rounded_layers_count();

            let mut input_ms = Vec::with_capacity(60);
            let mut paint_ms = Vec::with_capacity(60);
            let mut step_ms = Vec::with_capacity(60);
            let mut total_px = 0u64;
            let mut whole_frames = 0u32;

            pointer(
                &surface,
                &area,
                &first,
                &pointer_event(PointerKind::Down, 12.0, 12.0),
            );
            let _ = harness.draw_partial(&surface).unwrap();
            let _ = harness.flush_gpu().unwrap();

            let sweep_start = Instant::now();
            for step in 0..60 {
                let pos = if step < 30 { step } else { 59 - step };
                let y = 24.0 + (pos as f32) * 18.0;
                let x = 30.0 + ((step * 23) % 320) as f32;
                let t0 = Instant::now();
                pointer(
                    &surface,
                    &area,
                    &first,
                    &pointer_event(PointerKind::Move, x, y),
                );
                let t1 = Instant::now();
                let (px, whole) = harness.draw_partial(&surface).unwrap();
                let t2 = Instant::now();
                total_px += px;
                whole_frames += u32::from(whole);
                input_ms.push(t1.duration_since(t0).as_secs_f64() * 1000.0);
                paint_ms.push(t2.duration_since(t1).as_secs_f64() * 1000.0);
                step_ms.push(t2.duration_since(t0).as_secs_f64() * 1000.0);
            }
            std::hint::black_box(harness.flush_gpu().unwrap());
            let total_ms = sweep_start.elapsed().as_secs_f64() * 1000.0;
            let selected = selected_text(surface.key(), Some(&area)).unwrap_or_default();
            assert!(!selected.is_empty(), "expected non-empty drag selection");
            pointer(
                &surface,
                &area,
                &first,
                &pointer_event(PointerKind::Up, 30.0, 24.0),
            );
            clear();

            let collects = COLLECT_COUNT.with(std::cell::Cell::get);
            let lines = crate::text::lines_drawn_count();
            let rlines = crate::text::range_rect_lines_count();
            let layers = crate::render::rounded_layers_count();
            let input_mean = input_ms.iter().sum::<f64>() / input_ms.len() as f64;
            let paint_mean = paint_ms.iter().sum::<f64>() / paint_ms.len() as f64;
            let mut sorted = step_ms.clone();
            sorted.sort_by(f64::total_cmp);
            let p95 = sorted[(sorted.len() * 95 / 100).min(sorted.len() - 1)];
            let avg_dmg =
                (total_px as f64) / (60.0 * f64::from(size.0) * f64::from(size.1)) * 100.0;
            eprintln!(
                "bench_area_drag_selection (rows={rows}, 60 steps): total={total_ms:.2}ms input_mean={input_mean:.3}ms paint_mean={paint_mean:.3}ms step_p95={p95:.3}ms collect_walks={collects} lines_drawn={lines} range_lines={rlines} rounded_layers={layers} avg_dmg={avg_dmg:.1}% whole={whole_frames}"
            );
        }

        // 2) 1000-line syntax-highlighted single Text inside a rounded-xl overflow-hidden card.
        {
            let size = (800u32, 600u32);
            let surface = Surface::new(Default::default());
            surface.resized(size, 1.0);
            surface.root.state_mut().style.background_color = Color(0x0d11_17ff);

            const AREA: u32 = 3000;
            const SCROLL: u32 = 3001;
            const CARD: u32 = 3002;
            const CODE: u32 = 3003;

            let palette = [
                Color(0xff7b_72ff),
                Color(0xd2a8_ffff),
                Color(0x79c0_ffff),
                Color(0xa5d6_ffff),
                Color(0xc9d1_d9ff),
                Color(0x8b94_9eff),
                Color(0xffa6_57ff),
                Color(0x7ee7_87ff),
            ];
            let mut code_text = AttributedText::default();
            for line in 0..1000u32 {
                let parts = [
                    ("pub ", 0),
                    ("fn ", 0),
                    ("process_selection_", 1),
                    (&format!("{line:04}"), 2),
                    ("(ctx: ", 4),
                    ("&mut Context", 6),
                    (", delta: f32) -> bool { ", 4),
                    ("// track damage\n", 5),
                ];
                for (tok, color_idx) in parts {
                    code_text.push(
                        tok,
                        ResolvedTextStyle {
                            font_size: Points(13.0),
                            line_height: Points(20.0),
                            color: palette[color_idx],
                            ..ResolvedTextStyle::default()
                        },
                    );
                }
            }
            let (code_item, code_size) = make_text_item(&engine, CODE, Arc::new(code_text), 720.0);
            let card_h = code_size.height.0 + 32.0;

            let mut area_props = Box::<ViewProps>::default();
            area_props.selectable_view = true;
            let mut events = EventMask::default();
            events.set(EventKind::SelectionChange, true);

            let mut card_style = Box::<ViewStyle>::default();
            card_style.background_color = Color(0x161b_22ff);
            card_style.border_radius = Points(12.0);
            card_style.overflow_hidden = true;

            let items = vec![
                MountItem::Create {
                    id: AREA,
                    kind: ViewKind::View,
                },
                frame_item(AREA, 0.0, 0.0, 800.0, 600.0),
                MountItem::ViewProps {
                    id: AREA,
                    props: area_props,
                },
                MountItem::Events { id: AREA, events },
                MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child: AREA,
                    before: None,
                },
                MountItem::Create {
                    id: SCROLL,
                    kind: ViewKind::Scroll,
                },
                frame_item(SCROLL, 0.0, 0.0, 800.0, 600.0),
                scroll_config_item(SCROLL),
                MountItem::ScrollContent {
                    id: SCROLL,
                    size: Size::new(Points(800.0), Points(card_h + 40.0)),
                },
                MountItem::Insert {
                    parent: AREA,
                    child: SCROLL,
                    before: None,
                },
                MountItem::Create {
                    id: CARD,
                    kind: ViewKind::View,
                },
                frame_item(CARD, 24.0, 20.0, 752.0, card_h),
                MountItem::ViewStyle {
                    id: CARD,
                    style: card_style,
                },
                MountItem::Insert {
                    parent: SCROLL,
                    child: CARD,
                    before: None,
                },
                MountItem::Create {
                    id: CODE,
                    kind: ViewKind::Text,
                },
                frame_item(CODE, 16.0, 16.0, 720.0, code_size.height.0),
                MountItem::Insert {
                    parent: CARD,
                    child: CODE,
                    before: None,
                },
                code_item,
            ];
            apply_batch(&surface, items);

            let area = surface.view(AREA).unwrap();
            let code = surface.view(CODE).unwrap();
            let mut harness = crate::render::TestFrameHarness::new(size, 1.0).unwrap();
            harness.draw_whole(&surface).unwrap();
            let _ = harness.flush_gpu().unwrap();

            // Warm-up sweep.
            pointer(
                &surface,
                &area,
                &code,
                &pointer_event(PointerKind::Down, 60.0, 60.0),
            );
            for step in 0..8 {
                let y = 80.0 + (step as f32) * 40.0;
                pointer(
                    &surface,
                    &area,
                    &code,
                    &pointer_event(PointerKind::Move, 360.0, y),
                );
                let _ = harness.draw_partial(&surface).unwrap();
            }
            pointer(
                &surface,
                &area,
                &code,
                &pointer_event(PointerKind::Up, 360.0, 360.0),
            );
            let _ = harness.draw_partial(&surface).unwrap();
            let _ = harness.flush_gpu().unwrap();

            COLLECT_COUNT.with(|n| n.set(0));
            crate::text::reset_draw_counts();
            crate::render::reset_rounded_layers_count();

            let mut input_ms = Vec::with_capacity(60);
            let mut paint_ms = Vec::with_capacity(60);
            let mut step_ms = Vec::with_capacity(60);
            let mut total_px = 0u64;
            let mut whole_frames = 0u32;

            pointer(
                &surface,
                &area,
                &code,
                &pointer_event(PointerKind::Down, 60.0, 60.0),
            );
            let _ = harness.draw_partial(&surface).unwrap();
            let _ = harness.flush_gpu().unwrap();

            let sweep_start = Instant::now();
            for step in 0..60 {
                let pos = if step < 30 { step } else { 59 - step };
                let y = 76.0 + (pos as f32) * 16.0;
                let x = 80.0 + ((step * 37) % 520) as f32;
                let t0 = Instant::now();
                pointer(
                    &surface,
                    &area,
                    &code,
                    &pointer_event(PointerKind::Move, x, y),
                );
                let t1 = Instant::now();
                let (px, whole) = harness.draw_partial(&surface).unwrap();
                let t2 = Instant::now();
                total_px += px;
                whole_frames += u32::from(whole);
                input_ms.push(t1.duration_since(t0).as_secs_f64() * 1000.0);
                paint_ms.push(t2.duration_since(t1).as_secs_f64() * 1000.0);
                step_ms.push(t2.duration_since(t0).as_secs_f64() * 1000.0);
            }
            std::hint::black_box(harness.flush_gpu().unwrap());
            let total_ms = sweep_start.elapsed().as_secs_f64() * 1000.0;
            let selected = selected_text(surface.key(), Some(&area)).unwrap_or_default();
            assert!(
                !selected.is_empty(),
                "expected non-empty code drag selection"
            );
            pointer(
                &surface,
                &area,
                &code,
                &pointer_event(PointerKind::Up, 80.0, 76.0),
            );
            clear();

            let collects = COLLECT_COUNT.with(std::cell::Cell::get);
            let lines = crate::text::lines_drawn_count();
            let rlines = crate::text::range_rect_lines_count();
            let layers = crate::render::rounded_layers_count();
            let input_mean = input_ms.iter().sum::<f64>() / input_ms.len() as f64;
            let paint_mean = paint_ms.iter().sum::<f64>() / paint_ms.len() as f64;
            let mut sorted = step_ms.clone();
            sorted.sort_by(f64::total_cmp);
            let p95 = sorted[(sorted.len() * 95 / 100).min(sorted.len() - 1)];
            let avg_dmg =
                (total_px as f64) / (60.0 * f64::from(size.0) * f64::from(size.1)) * 100.0;
            eprintln!(
                "bench_area_drag_selection (code_1000_rounded, 60 steps): total={total_ms:.2}ms input_mean={input_mean:.3}ms paint_mean={paint_mean:.3}ms step_p95={p95:.3}ms collect_walks={collects} lines_drawn={lines} range_lines={rlines} rounded_layers={layers} avg_dmg={avg_dmg:.1}% whole={whole_frames}"
            );
        }

        // 3) 120-row x 3-col diff viewer (360 Text nodes with non-selectable chrome line numbers)
        //    inside a rounded-xl overflow-hidden card.
        {
            let size = (800u32, 600u32);
            let surface = Surface::new(Default::default());
            surface.resized(size, 1.0);
            surface.root.state_mut().style.background_color = Color(0x0d11_17ff);

            const AREA: u32 = 4000;
            const SCROLL: u32 = 4001;
            const CARD: u32 = 4002;
            const ROW_BASE: u32 = 5000;

            let rows = 120u32;
            let card_h = (rows * 22) as f32 + 24.0;

            let mut area_props = Box::<ViewProps>::default();
            area_props.selectable_view = true;
            let mut events = EventMask::default();
            events.set(EventKind::SelectionChange, true);

            let mut card_style = Box::<ViewStyle>::default();
            card_style.background_color = Color(0x161b_22ff);
            card_style.border_radius = Points(12.0);
            card_style.overflow_hidden = true;

            let mut items = vec![
                MountItem::Create {
                    id: AREA,
                    kind: ViewKind::View,
                },
                frame_item(AREA, 0.0, 0.0, 800.0, 600.0),
                MountItem::ViewProps {
                    id: AREA,
                    props: area_props,
                },
                MountItem::Events { id: AREA, events },
                MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child: AREA,
                    before: None,
                },
                MountItem::Create {
                    id: SCROLL,
                    kind: ViewKind::Scroll,
                },
                frame_item(SCROLL, 0.0, 0.0, 800.0, 600.0),
                scroll_config_item(SCROLL),
                MountItem::ScrollContent {
                    id: SCROLL,
                    size: Size::new(Points(800.0), Points(card_h + 40.0)),
                },
                MountItem::Insert {
                    parent: AREA,
                    child: SCROLL,
                    before: None,
                },
                MountItem::Create {
                    id: CARD,
                    kind: ViewKind::View,
                },
                frame_item(CARD, 24.0, 20.0, 752.0, card_h),
                MountItem::ViewStyle {
                    id: CARD,
                    style: card_style,
                },
                MountItem::Insert {
                    parent: SCROLL,
                    child: CARD,
                    before: None,
                },
            ];

            let code_style = ResolvedTextStyle {
                font_size: Points(13.0),
                line_height: Points(20.0),
                color: Color(0xc9d1_d9ff),
                ..ResolvedTextStyle::default()
            };
            let gutter_style = ResolvedTextStyle {
                font_size: Points(12.0),
                line_height: Points(20.0),
                color: Color(0x6e76_81ff),
                ..ResolvedTextStyle::default()
            };

            for r in 0..rows {
                let row_id = ROW_BASE + r * 4;
                let old_id = row_id + 1;
                let new_id = row_id + 2;
                let txt_id = row_id + 3;
                let y = 12.0 + (r * 22) as f32;
                items.push(MountItem::Create {
                    id: row_id,
                    kind: ViewKind::View,
                });
                items.push(frame_item(row_id, 0.0, y, 752.0, 22.0));
                items.push(MountItem::Insert {
                    parent: CARD,
                    child: row_id,
                    before: None,
                });

                for (cid, x, w, label) in [
                    (old_id, 8.0, 36.0, format!("{:>4}", r + 1)),
                    (new_id, 48.0, 36.0, format!("{:>4}", r + 1)),
                ] {
                    items.push(MountItem::Create {
                        id: cid,
                        kind: ViewKind::Text,
                    });
                    items.push(frame_item(cid, x, 1.0, w, 20.0));
                    items.push(MountItem::Insert {
                        parent: row_id,
                        child: cid,
                        before: None,
                    });
                    let mut t = AttributedText {
                        selectable: Some(false),
                        ..Default::default()
                    };
                    t.push(&label, gutter_style);
                    let (ti, _) = make_text_item(&engine, cid, Arc::new(t), w);
                    items.push(ti);
                }

                items.push(MountItem::Create {
                    id: txt_id,
                    kind: ViewKind::Text,
                });
                items.push(frame_item(txt_id, 96.0, 1.0, 640.0, 20.0));
                items.push(MountItem::Insert {
                    parent: row_id,
                    child: txt_id,
                    before: None,
                });
                let mut t = AttributedText::default();
                t.push(
                    &format!("+ let line_{r:03} = compute_selection_delta(old_range, new_range);"),
                    code_style,
                );
                let (ti, _) = make_text_item(&engine, txt_id, Arc::new(t), 640.0);
                items.push(ti);
            }
            apply_batch(&surface, items);

            let area = surface.view(AREA).unwrap();
            let first = surface.view(ROW_BASE + 3).unwrap();
            let mut harness = crate::render::TestFrameHarness::new(size, 1.0).unwrap();
            harness.draw_whole(&surface).unwrap();
            let _ = harness.flush_gpu().unwrap();

            // Warm-up sweep.
            pointer(
                &surface,
                &area,
                &first,
                &pointer_event(PointerKind::Down, 130.0, 46.0),
            );
            for step in 0..8 {
                let y = 66.0 + (step as f32) * 44.0;
                pointer(
                    &surface,
                    &area,
                    &first,
                    &pointer_event(PointerKind::Move, 420.0, y),
                );
                let _ = harness.draw_partial(&surface).unwrap();
            }
            pointer(
                &surface,
                &area,
                &first,
                &pointer_event(PointerKind::Up, 420.0, 380.0),
            );
            let _ = harness.draw_partial(&surface).unwrap();
            let _ = harness.flush_gpu().unwrap();

            COLLECT_COUNT.with(|n| n.set(0));
            crate::text::reset_draw_counts();
            crate::render::reset_rounded_layers_count();

            let mut input_ms = Vec::with_capacity(60);
            let mut paint_ms = Vec::with_capacity(60);
            let mut step_ms = Vec::with_capacity(60);
            let mut total_px = 0u64;
            let mut whole_frames = 0u32;

            pointer(
                &surface,
                &area,
                &first,
                &pointer_event(PointerKind::Down, 130.0, 46.0),
            );
            let _ = harness.draw_partial(&surface).unwrap();
            let _ = harness.flush_gpu().unwrap();

            let sweep_start = Instant::now();
            for step in 0..60 {
                let pos = if step < 30 { step } else { 59 - step };
                let y = 56.0 + (pos as f32) * 16.0;
                let x = 140.0 + ((step * 31) % 480) as f32;
                let t0 = Instant::now();
                pointer(
                    &surface,
                    &area,
                    &first,
                    &pointer_event(PointerKind::Move, x, y),
                );
                let t1 = Instant::now();
                let (px, whole) = harness.draw_partial(&surface).unwrap();
                let t2 = Instant::now();
                total_px += px;
                whole_frames += u32::from(whole);
                input_ms.push(t1.duration_since(t0).as_secs_f64() * 1000.0);
                paint_ms.push(t2.duration_since(t1).as_secs_f64() * 1000.0);
                step_ms.push(t2.duration_since(t0).as_secs_f64() * 1000.0);
            }
            std::hint::black_box(harness.flush_gpu().unwrap());
            let total_ms = sweep_start.elapsed().as_secs_f64() * 1000.0;
            let selected = selected_text(surface.key(), Some(&area)).unwrap_or_default();
            assert!(
                !selected.is_empty(),
                "expected non-empty diff drag selection"
            );
            pointer(
                &surface,
                &area,
                &first,
                &pointer_event(PointerKind::Up, 140.0, 56.0),
            );
            clear();

            let collects = COLLECT_COUNT.with(std::cell::Cell::get);
            let lines = crate::text::lines_drawn_count();
            let rlines = crate::text::range_rect_lines_count();
            let layers = crate::render::rounded_layers_count();
            let input_mean = input_ms.iter().sum::<f64>() / input_ms.len() as f64;
            let paint_mean = paint_ms.iter().sum::<f64>() / paint_ms.len() as f64;
            let mut sorted = step_ms.clone();
            sorted.sort_by(f64::total_cmp);
            let p95 = sorted[(sorted.len() * 95 / 100).min(sorted.len() - 1)];
            let avg_dmg =
                (total_px as f64) / (60.0 * f64::from(size.0) * f64::from(size.1)) * 100.0;
            eprintln!(
                "bench_area_drag_selection (diff_120_chrome, 60 steps): total={total_ms:.2}ms input_mean={input_mean:.3}ms paint_mean={paint_mean:.3}ms step_p95={p95:.3}ms collect_walks={collects} lines_drawn={lines} range_lines={rlines} rounded_layers={layers} avg_dmg={avg_dmg:.1}% whole={whole_frames}"
            );
        }
    }
}
