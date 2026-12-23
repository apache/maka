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
        KeptRows, SelectionModel, SelectionTexts, autoscroll_step, marker_of, reading_order,
        reorder,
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
    /// Each text view's transform to the root.
    to_root: Vec<Mat4>,
    /// The list marker beside each text (`selection::marker_of`).
    markers: Vec<Option<String>>,
    /// The last text left out (`selectable={false}`) while listing, its
    /// content and frame: maybe the marker of the next.
    chrome: Option<(String, Bounds<Points>)>,
    /// The area's transform to the root.
    area: Mat4,
}

impl Texts {
    /// The texts of `area` (none when it is not attached).
    fn of(area: &NshView) -> Texts {
        let mut texts = Texts {
            views: Vec::new(),
            texts: Vec::new(),
            frames: Vec::new(),
            to_root: Vec::new(),
            markers: Vec::new(),
            chrome: None,
            area: area.to_root().unwrap_or_default(),
        };
        if area.attached() {
            texts.collect(area);
        }
        texts
    }

    fn collect(&mut self, view: &NshView) {
        // In reading order: a virtual list's recycled cells are mounted
        // in no particular order.
        let start = self.views.len();
        let mut runs = Vec::new();
        view.with_children(|children| {
            for child in children {
                let from = self.views.len();
                self.add(child);
                self.collect(child);
                runs.push((child.state().frame, from..self.views.len()));
            }
        });
        if let Some(order) = reading_order(&runs) {
            reorder(&mut self.views, start, &order);
            reorder(&mut self.texts, start, &order);
            reorder(&mut self.frames, start, &order);
            reorder(&mut self.to_root, start, &order);
            reorder(&mut self.markers, start, &order);
        }
    }

    /// Adds `view` when it is text that takes part.
    fn add(&mut self, view: &NshView) {
        let (text, content) = {
            let s = view.state();
            match &s.text {
                Some(d) => (d.text.clone(), d.content),
                _ => return,
            }
        };
        let Some(to_root) = view.to_root() else {
            return;
        };
        let Some(frame) = self.to_area(&to_root, content) else {
            return;
        };
        if !takes_part(&text) {
            // A list marker, maybe: the next text's copy starts with it.
            self.chrome = Some((text.text.to_string(), frame));
            return;
        }
        self.markers
            .push(marker_of(self.chrome.take().as_ref(), frame));
        self.views.push(view.clone());
        self.texts.push(text);
        self.frames.push(frame);
        self.to_root.push(to_root);
    }

    /// `content` (a view's coordinates) in the area's: the bounds of its
    /// corners.
    fn to_area(&self, to_root: &Mat4, content: Bounds<Points>) -> Option<Bounds<Points>> {
        let (x, y) = (content.origin.x.0, content.origin.y.0);
        let (w, h) = (content.size.width.0, content.size.height.0);
        let mut min = (f32::INFINITY, f32::INFINITY);
        let mut max = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        for (cx, cy) in [(x, y), (x + w, y), (x, y + h), (x + w, y + h)] {
            let (rx, ry) = to_root.map(cx, cy)?;
            let (ax, ay) = self.area.unproject(rx, ry)?;
            min = (min.0.min(ax), min.1.min(ay));
            max = (max.0.max(ax), max.1.max(ay));
        }
        Some(rect(min.0, min.1, max.0 - min.0, max.1 - min.1))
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
        let local = self
            .area
            .map(p.x.0, p.y.0)
            .and_then(|(rx, ry)| self.to_root[i].unproject(rx, ry));
        let Some((x, y)) = local else { return 0 };
        crate::text::caret_at(&self.views[i].state(), x, y).unwrap_or(0)
    }

    fn key(&self, i: usize) -> u64 {
        u64::from(self.views[i].id())
    }

    fn continues(&self, i: usize) -> bool {
        self.views[i].state().props.continues_text
    }

    fn marker(&self, i: usize) -> Option<&str> {
        self.markers[i].as_deref()
    }

    fn range_bounds(&self, i: usize, range: Range<u32>) -> Option<Bounds<Points>> {
        let local = crate::text::range_bounds(&self.views[i].state(), range.start, range.end)?;
        self.to_area(&self.to_root[i], local)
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
        for view in std::mem::replace(&mut self.highlighted, highlighted) {
            if !self.highlighted.contains(&view) {
                set_range(&view, None);
            }
        }
    }

    /// Takes the highlights away.
    fn unhighlight(&mut self) {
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
    let changed = view
        .state()
        .text
        .as_ref()
        .is_some_and(|d| d.area_range.replace(range) != range);
    if changed {
        view.changed();
    }
}

thread_local! {
    /// The area last pressed or selected in. Taken out while it is worked
    /// on, so nothing called meanwhile (a redraw, a menu's message loop)
    /// finds it borrowed.
    static CURRENT: RefCell<Option<Current>> = const { RefCell::new(None) };
    /// Texts or the tree changed since the last batch ended.
    static DIRTY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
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

fn put(current: Current) {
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
        None => report(surface),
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
            let texts = Texts::of(&current.area);
            let text = current.model.text(&texts);
            let dragging = !text.is_empty() && current.dragging;
            Selected {
                text,
                start: current.model.start_offset(&texts),
                bounds: current.model.selected_bounds(&texts),
                ends: current.model.ends(&texts),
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

/// A mount item changed texts, the tree or where views are: the selection
/// is clamped to them, and its box measured again, at the end of the
/// batch.
pub(crate) fn tree_changed() {
    DIRTY.set(true);
}

/// The batch is applied: the selection follows new content, and ends
/// with its area.
pub(crate) fn end_batch(surface: &Rc<Surface>) {
    if !DIRTY.get() {
        return;
    }
    let Some(mut current) = take(surface.key(), None) else {
        return;
    };
    DIRTY.set(false);
    let gone = !current.area.attached() || !current.area.state().props.selectable_view;
    if gone {
        end(current);
        return;
    }
    if current.model.is_empty() && !current.dragging && current.down.is_none() {
        put(current);
        return;
    }
    let texts = Texts::of(&current.area);
    current.model.texts_changed(&texts);
    current.apply(&texts);
    put(current);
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
        put(current);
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
            let texts = Texts::of(area);
            // Content may have changed while the selection was empty and idle.
            let changed = current.model.texts_changed(&texts);
            if current.model.press(&texts, at, clicks, extend) || changed {
                current.apply(&texts);
            }
            let handled = !current.over_press;
            put(current);
            handled
        }
        PointerKind::Move => {
            let Some(mut current) = take(key, Some(area)) else {
                return false;
            };
            let Some((x0, y0)) = current.down else {
                put(current);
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
                    put(current);
                    return false;
                }
                current.dragging = true;
                started_drag = true;
            }
            let texts = Texts::of(area);
            let changed = started_drag && current.model.texts_changed(&texts);
            if current.model.drag(&texts, at) || changed {
                current.apply(&texts);
            }
            current.last = area.to_root().and_then(|m| m.map(event.x, event.y));
            let focus = current
                .model
                .focus()
                .and_then(|f| texts.views.get(f.text).cloned());
            let past = current
                .last
                .and_then(|(x, y)| past_edge(area, focus, x, y))
                .is_some();
            if past && !current.autoscrolling {
                current.autoscrolling = true;
                schedule(Rc::downgrade(surface));
            }
            put(current);
            true
        }
        PointerKind::Up | PointerKind::Cancel => {
            let Some(mut current) = take(key, Some(area)) else {
                return false;
            };
            let handled =
                current.down.take().is_some() && std::mem::replace(&mut current.dragging, false);
            put(current);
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
        put(current);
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
        put(current);
        return;
    }
    if let Some((ax, ay)) = area.to_root().and_then(|m| m.unproject(x, y)) {
        let texts = Texts::of(&area);
        if current.model.drag(&texts, point(Points(ax), Points(ay))) {
            current.apply(&texts);
        }
    }
    put(current);
    schedule(surface);
}

/// Copies the selection of `area`, if it is current and has one: its text
/// and, with bold, italic or links, its HTML (`SelectionModel::html`).
fn copy(surface: u64, area: Option<&NshView>) {
    let Some(current) = take(surface, area) else {
        return;
    };
    let copied = (!current.model.is_empty()).then(|| {
        let texts = Texts::of(&current.area);
        (current.model.text(&texts), current.model.html(&texts))
    });
    put(current);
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
        let texts = Texts::of(&current.area);
        current.model.text(&texts)
    });
    // A selection of hidden characters only copies nothing.
    let text = text.filter(|t| !t.is_empty());
    put(current);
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
    let texts = Texts::of(area);
    if current.model.select_all(&texts) {
        current.apply(&texts);
    }
    put(current);
}

/// The app's items of `area`'s selection menu (`selectionMenu`), after a
/// separator: each reports its id as the root's `Menu` event.
fn app_items(area: &NshView, out: &mut Vec<crate::chrome::LocalItem>) {
    use nsh_core::desktop::MenuItem;

    use crate::chrome::LocalItem;
    let menu = area.state().props.selection_menu.clone();
    if menu.is_empty() {
        return;
    }
    out.push(LocalItem::Separator);
    for item in menu.iter() {
        match item {
            MenuItem::Action(action) => {
                let id = action.id;
                out.push(LocalItem::Item {
                    role: None,
                    label: action.label.clone(),
                    enabled: action.enabled,
                    action: Rc::new(move |s| {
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

/// A right click in `area`: Copy (its selection), Select All and the app's items.
pub(crate) fn context_menu(surface: &Rc<Surface>, area: &NshView) {
    use nsh_core::desktop::MenuRole;

    use crate::chrome::LocalItem;
    let key = surface.key();
    let selected = selected_text(key, Some(area)).is_some_and(|t| !t.is_empty());
    let (copied, all) = (area.clone(), area.clone());
    let mut items = vec![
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
    app_items(area, &mut items);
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
                    current.apply(&Texts::of(&area));
                }
                put(current);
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
            tree_changed();
            end_batch(&surface);
            assert!(!DIRTY.get());
            assert!(CURRENT.with_borrow(|c| {
                c.as_ref()
                    .is_some_and(|cur| cur.area == area && cur.model.focus().is_some())
            }));

            // While dragging, end_batch MUST still recollect and clear the missing anchored text.
            CURRENT.with_borrow_mut(|c| c.as_mut().unwrap().dragging = true);
            tree_changed();
            end_batch(&surface);
            assert!(CURRENT.with_borrow(|c| {
                c.as_ref()
                    .is_some_and(|cur| cur.area == area && cur.model.focus().is_none())
            }));

            // Detaching the area still clears it even when empty and not dragging.
            CURRENT.with_borrow_mut(|c| c.as_mut().unwrap().dragging = false);
            surface.root.unparent_children(&[area]);
            tree_changed();
            end_batch(&surface);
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
            tree_changed();
            end_batch(&surface);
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
            tree_changed();
            end_batch(&surface);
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
            tree_changed();
            end_batch(&surface);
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
}
