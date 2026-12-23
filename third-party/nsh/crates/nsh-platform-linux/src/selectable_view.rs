//! Selectable views (`ViewProps::selectable_view`: `View`'s
//! `selectable`, a selectable `TextView`): one selection across the texts of
//! a view's subtree, from text to text, as a browser selects across a
//! page. The selection itself is [`nsh_core::selection`]'s model; this
//! module lists an area's texts for it ([`Texts`]), feeds it the mouse's
//! gestures and draws what it selects.
//!
//! - The texts of an area are the text views of its subtree, depth first
//!   (document order), whose text is not `selectable={false}`; an area
//!   inside another is part of the outer one (only the outermost is
//!   active). Frames are the texts' content boxes in the area's
//!   coordinates, through GTK's allocation transforms (frames, scroll
//!   offsets, shifts); hit-testing is the main thread's layout of each
//!   text ([`LinuxLayout::hit_test`]).
//! - Gestures come from `input.rs`, whose pointer handlers serve real and
//!   simulated (`nsh test --target linux`) input alike: a mouse press in an area presses
//!   the model (the click count as GTK counts double clicks; Shift+click
//!   extends), drags past [`SELECT_SLOP`] (or [`SELECT_SLOP_PRESS`] over a
//!   press target inside the area, so links still press) drag it and
//!   cancel the press, the release sets the primary selection. Any press
//!   elsewhere (a touch, another area, a hosted widget, anything outside)
//!   clears it: one selection per surface. Dragging past the edge of a
//!   scroll view around the area scrolls it ([`autoscroll`]).
//! - While it has a selection the area view takes keyboard focus: Ctrl+A
//!   selects all of the area, Ctrl+C / Ctrl+Insert copy, Escape clears;
//!   so do the window menu's Copy and Select All roles (the `clipboard` /
//!   `selection` action groups on the area). Losing the focus clears it,
//!   which also ends a single text's selection when an area takes the
//!   focus, and the other way around.
//! - Each text draws its part ([`ViewState::area_selection`]) with the
//!   single-text highlight (`text::draw`); texts in an area never run a
//!   selection of their own.
//! - Batches touching an area's subtree mark it; at the end of the batch
//!   its texts are listed again, the model told ([`SelectionModel::texts_changed`])
//!   and the highlights redrawn.
//!
//! [`ViewState::area_selection`]: crate::view::ViewState::area_selection

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gtk4::{self as gtk, gdk, gio, glib, graphene, prelude::*};
use nsh_core::{
    AttributedText, EventKind, EventPayload, NodeId, PayloadValue, TextLayout,
    geometry::{Bounds, Point, Points},
    selection::{
        KeptRows, SelectionModel, SelectionTexts, autoscroll_step, marker_of, reading_order,
        reorder,
    },
};
use rustc_hash::FxHashMap;

use crate::{
    surface::Surface,
    text::{LinuxLayout, SELECT_SLOP, SELECT_SLOP_PRESS},
    view::NshView,
};

/// The selectable views of a surface and the mouse's gesture in one.
#[derive(Default)]
pub(crate) struct State {
    /// Every view with `selectable_view`, by node id (nested ones too).
    areas: RefCell<FxHashMap<NodeId, Area>>,
    /// The mouse is down in an area.
    drag: RefCell<Option<Drag>>,
    /// The last press, for counting double and triple clicks.
    click: Cell<Option<Click>>,
}

/// One selectable view.
struct Area {
    view: glib::WeakRef<NshView>,
    model: SelectionModel,
    /// The texts that draw part of the selection.
    highlighted: Vec<glib::WeakRef<NshView>>,
    /// The virtual list rows its ends are in, kept rendered.
    kept: KeptRows,
    /// A batch changed its subtree.
    dirty: bool,
    /// Its keys and focus controllers.
    controllers: [gtk::EventController; 2],
    /// The selected text last reported to its `onSelectionChange`.
    reported: String,
    /// The ends last reported with it (`SelectionModel::ends`).
    reported_ends: Option<[(u64, u32); 2]>,
    /// Whether the last report was emitted during an active drag.
    reported_dragging: bool,
}

/// The mouse pressed in an area.
struct Drag {
    area: NodeId,
    /// The root view of the window it went down in: the drag's points are
    /// in its coordinates (an app window's root is not the surface's).
    root: NshView,
    /// Where it went down (root coordinates).
    start: (f32, f32),
    /// How far it moves before it selects.
    slop: f32,
    /// It selects (moved past the slop, or a double / triple click or a
    /// Shift+click that selected on the press).
    selecting: bool,
    /// Where it is (root coordinates).
    last: (f32, f32),
    /// The timer scrolling a scroll view while the pointer is past its
    /// edge.
    autoscroll: Option<glib::SourceId>,
}

#[derive(Debug, Clone, Copy)]
struct Click {
    area: NodeId,
    time: f64,
    x: f32,
    y: f32,
    count: u32,
}

/// The texts of an area, in document order.
#[derive(Default)]
struct Texts {
    items: Vec<Item>,
}

struct Item {
    view: NshView,
    text: Arc<AttributedText>,
    layout: TextLayout,
    /// The content box, in the area's coordinates.
    frame: Bounds<Points>,
    /// Whether it continues the text before it (`ViewProps::continues_text`).
    continues: bool,
    /// The list marker beside it (`selection::marker_of`).
    marker: Option<String>,
}

impl SelectionTexts for Texts {
    fn len(&self) -> usize {
        self.items.len()
    }

    fn content(&self, i: usize) -> &str {
        &self.items[i].text.text
    }

    fn copied(&self, i: usize, range: std::ops::Range<u32>) -> String {
        self.items[i].text.copied_text(range)
    }

    fn attributed(&self, i: usize) -> Option<&AttributedText> {
        Some(&self.items[i].text)
    }

    fn frame(&self, i: usize) -> Bounds<Points> {
        self.items[i].frame
    }

    fn key(&self, i: usize) -> u64 {
        // The text view's node: the selection follows it when texts come
        // or go before it.
        u64::from(self.items[i].view.id())
    }

    fn continues(&self, i: usize) -> bool {
        self.items[i].continues
    }

    fn marker(&self, i: usize) -> Option<&str> {
        self.items[i].marker.as_deref()
    }

    fn offset_at(&self, i: usize, point: Point<Points>) -> u32 {
        let item = &self.items[i];
        item.layout.downcast::<LinuxLayout>().map_or(0, |l| {
            l.hit_test(
                (point.x - item.frame.origin.x).0,
                (point.y - item.frame.origin.y).0,
            )
            .offset
        })
    }
}

/// Lists the texts of `area`.
fn collect(area: &NshView) -> Texts {
    type Chrome = Option<(String, Bounds<Points>)>;
    fn walk(area: &NshView, view: &NshView, out: &mut Vec<Item>, chrome: &mut Chrome) {
        {
            let s = view.state();
            if s.style.hidden {
                return;
            }
            if let Some(drawn) = &s.text {
                let origin = drawn.content.origin;
                let at = view
                    .compute_point(area, &graphene::Point::new(origin.x.0, origin.y.0))
                    .map_or(origin, |p| Point::new(Points(p.x()), Points(p.y())));
                let frame = Bounds::new(at, drawn.content.size);
                if drawn.text.selectable == Some(false) {
                    *chrome = Some((drawn.text.text.to_string(), frame));
                } else {
                    out.push(Item {
                        view: view.clone(),
                        text: drawn.text.clone(),
                        layout: drawn.layout.clone(),
                        frame,
                        continues: s.props.continues_text,
                        marker: marker_of(chrome.take().as_ref(), frame),
                    });
                }
            }
        }
        // In reading order: a virtual list's recycled cells are mounted
        // in no particular order.
        let start = out.len();
        let mut runs = Vec::new();
        for child in view.child_views() {
            let from = out.len();
            walk(area, &child, out, chrome);
            runs.push((child.state().frame, from..out.len()));
        }
        if let Some(order) = reading_order(&runs) {
            reorder(out, start, &order);
        }
    }
    let mut items = Vec::new();
    walk(area, area, &mut items, &mut None);
    Texts { items }
}

/// The outermost selectable view around `view` (itself included).
pub(crate) fn area_of(view: &NshView) -> Option<NshView> {
    let mut area = None;
    let mut current = Some(view.clone());
    while let Some(v) = current {
        if v.state().props.selectable_view {
            area = Some(v.clone());
        }
        current = v.parent_view();
    }
    area
}

/// Whether `view` draws text that takes part in an area (its pointer is
/// the I-beam).
pub(crate) fn takes_part(view: &NshView) -> bool {
    let part = view
        .state()
        .text
        .as_ref()
        .is_some_and(|t| t.text.selectable != Some(false));
    part && area_of(view).is_some() && !in_control(view)
}

/// A point in root coordinates in `area`'s.
fn to_area(root: &NshView, area: &NshView, (x, y): (f32, f32)) -> Point<Points> {
    let (x, y) = root
        .compute_point(area, &graphene::Point::new(x, y))
        .map_or((x, y), |p| (p.x(), p.y()));
    Point::new(Points(x), Points(y))
}

fn view_of(surface: &Surface, id: NodeId) -> Option<NshView> {
    surface
        .selection
        .areas
        .borrow()
        .get(&id)
        .and_then(|a| a.view.upgrade())
}

// --- Mounting -----------------------------------------------------------------------

/// `view`'s props changed: it became a selectable view or stopped being one.
pub(crate) fn props_changed(surface: &Rc<Surface>, view: &NshView) {
    let on = view.state().props.selectable_view;
    let id = view.id();
    let state = &surface.selection;
    let current = state
        .areas
        .borrow()
        .get(&id)
        .is_some_and(|a| a.view.upgrade().as_ref() == Some(view));
    match (current, on) {
        (false, true) => {
            let area = Area::install(surface, view);
            if let Some(old) = state.areas.borrow_mut().insert(id, area) {
                old.uninstall();
            }
        }
        (true, false) => {
            if state.drag.borrow().as_ref().is_some_and(|d| d.area == id)
                && let Some(mut drag) = state.drag.take()
                && let Some(timer) = drag.autoscroll.take()
            {
                timer.remove();
            }
            let had_report = state.areas.borrow_mut().get_mut(&id).is_some_and(|a| {
                a.model.clear();
                !a.reported.is_empty() || a.reported_dragging
            });
            if had_report {
                apply(surface, id, view, &Texts::default());
            }
            let old = state.areas.borrow_mut().remove(&id);
            if let Some(old) = old {
                old.uninstall();
            }
        }
        _ => {}
    }
}

/// A batch changed `view` (its text, its place in the tree): the area
/// around it lists its texts again at the end of the batch.
pub(crate) fn touched(surface: &Surface, view: &NshView) {
    let state = &surface.selection;
    if state.areas.borrow().is_empty() {
        return;
    }
    if let Some(area) = area_of(view)
        && let Some(a) = state.areas.borrow_mut().get_mut(&area.id())
    {
        a.dirty = true;
    }
}

/// The batch is applied: areas it changed list their texts again.
pub(crate) fn end_batch(surface: &Rc<Surface>) {
    let state = &surface.selection;
    let dirty: Vec<(NodeId, NshView)> = {
        let mut areas = state.areas.borrow_mut();
        if areas.is_empty() {
            return;
        }
        areas.retain(|_, a| a.view.upgrade().is_some());
        areas
            .iter_mut()
            .filter_map(|(&id, a)| {
                std::mem::take(&mut a.dirty).then(|| Some((id, a.view.upgrade()?)))?
            })
            .collect()
    };
    for (id, view) in dirty {
        // An area inside another is part of the outer one.
        if area_of(&view).as_ref() != Some(&view) {
            continue;
        }
        let texts = collect(&view);
        // The I-beam, for texts that came in with no cursor of their own.
        for item in texts.items.iter().filter(|i| i.view.cursor().is_none()) {
            crate::input::style_changed(&item.view);
        }
        // Highlights follow the texts even when the model stays as it was
        // (a text inserted before the selection moves it to the next).
        let selected = state.areas.borrow_mut().get_mut(&id).is_some_and(|a| {
            a.model.texts_changed(&texts);
            !a.model.is_empty() || !a.highlighted.is_empty()
        });
        if selected {
            apply(surface, id, &view, &texts);
        }
    }
}

/// Forgets every area (the surface's views are gone).
pub(crate) fn reset(surface: &Surface) {
    let state = &surface.selection;
    if let Some(mut drag) = state.drag.take()
        && let Some(timer) = drag.autoscroll.take()
    {
        timer.remove();
    }
    state.click.set(None);
    let areas = std::mem::take(&mut *state.areas.borrow_mut());
    for (_, area) in areas {
        area.uninstall();
    }
}

impl Area {
    /// Gives `view` the controllers and actions of an area.
    fn install(surface: &Rc<Surface>, view: &NshView) -> Area {
        let id = view.id();
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(surface);
        keys.connect_key_pressed(move |_, key, _, modifiers| match weak.upgrade() {
            Some(surface) if key_in(&surface, id, key, modifiers) => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        });
        let focus = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(surface);
        focus.connect_is_focus_notify(move |c| {
            // The window going to the background keeps its focus widget,
            // and so the selection.
            let Some(surface) = weak.upgrade() else {
                return;
            };
            let Some(view) = c.widget() else { return };
            // Its edit menu (a popover, which leaves the window with no
            // focus widget) keeps it too.
            let inside = view
                .root()
                .and_then(|r| r.focus())
                .is_none_or(|f| f == view || f.is_ancestor(&view));
            if !c.is_focus() && !inside {
                clear(&surface, id);
            }
        });
        view.add_controller(keys.clone());
        view.add_controller(focus.clone());
        // The window menu's editing roles run the focused widget's actions.
        let action = |name: &str, f: fn(&Rc<Surface>, NodeId)| {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(surface);
            action.connect_activate(move |_, _| {
                if let Some(surface) = weak.upgrade() {
                    f(&surface, id);
                }
            });
            let group = gio::SimpleActionGroup::new();
            group.add_action(&action);
            group
        };
        view.insert_action_group("clipboard", Some(&action("copy", copy)));
        view.insert_action_group("selection", Some(&action("select-all", select_all)));
        Area {
            view: view.downgrade(),
            model: SelectionModel::new(),
            highlighted: Vec::new(),
            kept: KeptRows::default(),
            dirty: true,
            controllers: [keys.upcast(), focus.upcast()],
            reported: String::new(),
            reported_ends: None,
            reported_dragging: false,
        }
    }

    /// Takes the selection, controllers and actions off the view.
    fn uninstall(self) {
        unhighlight(&self.highlighted, &[]);
        let Some(view) = self.view.upgrade() else {
            return;
        };
        for c in &self.controllers {
            view.remove_controller(c);
        }
        view.insert_action_group("clipboard", None::<&gio::ActionGroup>);
        view.insert_action_group("selection", None::<&gio::ActionGroup>);
        view.set_focusable(false);
    }
}

// --- Gestures -----------------------------------------------------------------------

/// A pointer went down on `hit` (a hosted widget when `native`): clears a
/// selection anywhere else, and returns the area a mouse press there
/// selects in (its drags select rather than pan).
pub(crate) fn pressed(
    surface: &Surface,
    hit: &NshView,
    mouse: bool,
    native: bool,
) -> Option<NshView> {
    let state = &surface.selection;
    if state.areas.borrow().is_empty() {
        return None;
    }
    let area = area_of(hit).filter(|_| !native);
    let keep = area.as_ref().map(NshView::id);
    let others: Vec<NodeId> = state
        .areas
        .borrow()
        .iter()
        .filter(|&(&id, a)| Some(id) != keep && !a.model.is_empty())
        .map(|(&id, _)| id)
        .collect();
    for id in others {
        clear(surface, id);
    }
    area.filter(|_| mouse)
}

/// The mouse went down at `(x, y)` (root coordinates) in `area`; the press
/// is over a press target inside the area when `over_press`.
pub(crate) fn begin(
    surface: &Surface,
    area: &NshView,
    (x, y): (f32, f32),
    time: f64,
    modifiers: gdk::ModifierType,
    over_press: bool,
) {
    let state = &surface.selection;
    let id = area.id();
    let root = crate::input::event_root(surface);
    let count = click_count(state, id, x, y, time);
    let extend = count == 1 && modifiers.contains(gdk::ModifierType::SHIFT_MASK);
    if let Some(mut old) = state.drag.take()
        && let Some(timer) = old.autoscroll.take()
    {
        timer.remove();
    }
    state.drag.replace(Some(Drag {
        area: id,
        root: root.clone(),
        start: (x, y),
        slop: if over_press {
            SELECT_SLOP_PRESS
        } else {
            SELECT_SLOP
        },
        selecting: count > 1 || extend,
        last: (x, y),
        autoscroll: None,
    }));
    let texts = collect(area);
    let point = to_area(&root, area, (x, y));
    let changed = state
        .areas
        .borrow_mut()
        .get_mut(&id)
        .is_some_and(|a| a.model.press(&texts, point, count, extend));
    if changed {
        apply(surface, id, area, &texts);
    } else if count > 1 || extend {
        report(surface, id, area, &texts);
    }
}

/// The press's click count: 2 or 3 when it follows the last one quickly
/// and close by, in the same area, as GTK counts them.
fn click_count(state: &State, area: NodeId, x: f32, y: f32, time: f64) -> u32 {
    let settings = gtk::Settings::default();
    let interval = settings.as_ref().map_or(400, |s| s.gtk_double_click_time()) as f64;
    let distance = settings
        .as_ref()
        .map_or(5, |s| s.gtk_double_click_distance()) as f32;
    let count = match state.click.get() {
        Some(c)
            if c.area == area
                && time - c.time >= 0.0
                && time - c.time <= interval
                && (x - c.x).abs() <= distance
                && (y - c.y).abs() <= distance =>
        {
            (c.count % 3) + 1
        }
        _ => 1,
    };
    state.click.set(Some(Click {
        area,
        time,
        x,
        y,
        count,
    }));
    count
}

/// The mouse moved to `(x, y)` (root coordinates) while down: past the
/// slop the selection follows it. Returns whether it selects (the press
/// under it is over).
pub(crate) fn dragged(surface: &Rc<Surface>, x: f32, y: f32) -> bool {
    {
        let mut drag = surface.selection.drag.borrow_mut();
        let Some(d) = drag.as_mut() else {
            return false;
        };
        d.last = (x, y);
        if !d.selecting {
            if (x - d.start.0).hypot(y - d.start.1) <= d.slop {
                return false;
            }
            d.selecting = true;
        }
    }
    follow(surface);
    autoscroll(surface);
    true
}

/// The selection follows the dragging mouse.
fn follow(surface: &Surface) {
    let Some((id, root, last)) = surface
        .selection
        .drag
        .borrow()
        .as_ref()
        .map(|d| (d.area, d.root.clone(), d.last))
    else {
        return;
    };
    let Some(area) = view_of(surface, id) else {
        return;
    };
    let texts = collect(&area);
    let point = to_area(&root, &area, last);
    let changed = surface
        .selection
        .areas
        .borrow_mut()
        .get_mut(&id)
        .is_some_and(|a| a.model.drag(&texts, point));
    if changed {
        apply(surface, id, &area, &texts);
    }
}

/// The mouse came up (or the grab broke).
pub(crate) fn released(surface: &Surface) {
    let Some(mut drag) = surface.selection.drag.take() else {
        return;
    };
    if let Some(timer) = drag.autoscroll.take() {
        timer.remove();
    }
    if !drag.selecting {
        return;
    }
    // X11 / Wayland: what is selected is the primary selection.
    if let Some((area, text)) = selected_text(surface, drag.area) {
        area.primary_clipboard().set_text(&text);
    }
    if let Some(area) = view_of(surface, drag.area) {
        let texts = collect(&area);
        report(surface, drag.area, &area, &texts);
    }
}

// --- Autoscroll ---------------------------------------------------------------------

/// How often a drag past a scroll view's edge scrolls it (ms).
const AUTOSCROLL_INTERVAL: u64 = 16;

/// The innermost scroll view around the selection's focus (one inside the
/// dragging mouse's area, a wide table's horizontal scroll, #2996, then
/// those around it) that the mouse is near or past an edge of, and by how
/// much to scroll it (wheel deltas, [`autoscroll_step`]).
fn autoscroll_target(surface: &Surface) -> Option<(NshView, f32, f32)> {
    let (id, root, last) = surface
        .selection
        .drag
        .borrow()
        .as_ref()
        .filter(|d| d.selecting)
        .map(|d| (d.area, d.root.clone(), d.last))?;
    let mut current = focus_view(surface, id).or_else(|| view_of(surface, id));
    while let Some(view) = current {
        current = view.parent_view();
        let (horizontal, w, h) = {
            let s = view.state();
            let Some(scroll) = &s.scroll else { continue };
            (
                scroll.horizontal,
                s.frame.size.width.0,
                s.frame.size.height.0,
            )
        };
        let (x, y) = root
            .compute_point(&view, &graphene::Point::new(last.0, last.1))
            .map_or(last, |p| (p.x(), p.y()));
        let (dx, dy) = if horizontal {
            (autoscroll_step(Points(x), Points(w)).0, 0.0)
        } else {
            (0.0, autoscroll_step(Points(y), Points(h)).0)
        };
        if (dx, dy) != (0.0, 0.0) && crate::scroll::can_scroll(&view, dx, dy) {
            return Some((view, dx, dy));
        }
    }
    None
}

/// The text the focus of area `id`'s selection is in.
fn focus_view(surface: &Surface, id: NodeId) -> Option<NshView> {
    let area = view_of(surface, id)?;
    let focus = surface.selection.areas.borrow().get(&id)?.model.focus()?;
    collect(&area)
        .items
        .into_iter()
        .nth(focus.text)
        .map(|i| i.view)
}

/// Starts scrolling the scroll view the dragging mouse is past the edge
/// of, while it stays there.
fn autoscroll(surface: &Rc<Surface>) {
    let running = surface
        .selection
        .drag
        .borrow()
        .as_ref()
        .is_none_or(|d| d.autoscroll.is_some());
    if running || autoscroll_target(surface).is_none() {
        return;
    }
    let weak = Rc::downgrade(surface);
    let timer = glib::timeout_add_local(Duration::from_millis(AUTOSCROLL_INTERVAL), move || {
        let Some(surface) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let Some((view, dx, dy)) = autoscroll_target(&surface) else {
            if let Some(d) = surface.selection.drag.borrow_mut().as_mut() {
                d.autoscroll = None;
            }
            return glib::ControlFlow::Break;
        };
        crate::scroll::wheel(&surface, &view, dx, dy);
        follow(&surface);
        glib::ControlFlow::Continue
    });
    match surface.selection.drag.borrow_mut().as_mut() {
        Some(d) => d.autoscroll = Some(timer),
        None => timer.remove(),
    }
}

// --- Keys and copying ---------------------------------------------------------------

/// A key pressed while focus is in the area: Ctrl+A, Ctrl+C,
/// Ctrl+Insert, Escape.
fn key_in(surface: &Rc<Surface>, id: NodeId, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
    use gdk::Key;
    let ctrl = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
    let selected = surface
        .selection
        .areas
        .borrow()
        .get(&id)
        .is_some_and(|a| !a.model.is_empty());
    match key {
        Key::c | Key::C | Key::Insert if ctrl && selected => copy(surface, id),
        Key::a | Key::A if ctrl => select_all(surface, id),
        // Without a selection Escape goes on (to going back).
        Key::Escape if selected => clear(surface, id),
        _ => return false,
    }
    true
}

/// The selected text of area `id`, as a copy gives it.
fn selected_text(surface: &Surface, id: NodeId) -> Option<(NshView, String)> {
    selected(surface, id, false).map(|(area, text, _)| (area, text))
}

/// The selected text of area `id` and, with `html`, its HTML
/// (`SelectionModel::html`: with bold, italic or links).
fn selected(
    surface: &Surface,
    id: NodeId,
    html: bool,
) -> Option<(NshView, String, Option<String>)> {
    let area = view_of(surface, id)?;
    let texts = collect(&area);
    let (text, html) = {
        let areas = surface.selection.areas.borrow();
        let model = &areas.get(&id)?.model;
        if model.is_empty() {
            return None;
        }
        (
            model.text(&texts),
            html.then(|| model.html(&texts)).flatten(),
        )
    };
    // A selection of hidden characters only copies nothing.
    if text.is_empty() {
        return None;
    }
    Some((area, text, html))
}

/// Whether selectable view `area` has a selection to copy.
pub(crate) fn has_selection(surface: &Surface, area: &NshView) -> bool {
    selected_text(surface, area.state().id).is_some()
}

/// Copies area `id`'s selection to the clipboard.
fn copy(surface: &Rc<Surface>, id: NodeId) {
    match selected(surface, id, true) {
        // Bold, italic and links are kept in a rich text editor.
        Some((_, text, Some(html))) => crate::system::set_clipboard_html(&text, &html),
        Some((area, text, None)) => area.clipboard().set_text(&text),
        None => {}
    }
}

/// Selects every text of area `id`.
fn select_all(surface: &Rc<Surface>, id: NodeId) {
    let Some(area) = view_of(surface, id) else {
        return;
    };
    let texts = collect(&area);
    let changed = surface
        .selection
        .areas
        .borrow_mut()
        .get_mut(&id)
        .is_some_and(|a| a.model.select_all(&texts));
    if changed {
        apply(surface, id, &area, &texts);
    }
}

/// `ref.selectAll()` on `view` (`Command::SelectAll`): selects every text
/// of the selectable view `view` is or is inside, as Ctrl+A does, and
/// clears the other areas' selections as a press there would.
pub(crate) fn select_in(surface: &Rc<Surface>, view: &NshView) {
    let Some(area) = area_of(view) else {
        return;
    };
    let id = area.id();
    let others: Vec<NodeId> = surface
        .selection
        .areas
        .borrow()
        .iter()
        .filter(|&(&other, a)| other != id && !a.model.is_empty())
        .map(|(&other, _)| other)
        .collect();
    for other in others {
        clear(surface, other);
    }
    select_all(surface, id);
}

/// A JS responder at `responder` took the pointer: when it is inside the
/// area the mouse is selecting in (a scroll bar's thumb over a `TextView`),
/// the drag ends and the area's selection clears, as the control drags
/// instead.
pub(crate) fn responder_granted(surface: &Surface, responder: &NshView) {
    let Some(id) = surface.selection.drag.borrow().as_ref().map(|d| d.area) else {
        return;
    };
    if !view_of(surface, id).is_some_and(|area| area == *responder || responder.is_ancestor(&area))
    {
        return;
    }
    if let Some(mut drag) = surface.selection.drag.take()
        && let Some(timer) = drag.autoscroll.take()
    {
        timer.remove();
    }
    clear(surface, id);
}

/// `ref.clearSelection()` on `view` (`Command::ClearSelection`): clears
/// the selections of the areas that are `view`, inside it or around it.
pub(crate) fn clear_in(surface: &Surface, view: &NshView) {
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
    let ids: Vec<NodeId> = surface.selection.areas.borrow().keys().copied().collect();
    for id in ids {
        if view_of(surface, id).is_some_and(|area| within(&area, view) || within(view, &area)) {
            clear(surface, id);
        }
    }
}

/// Clears area `id`'s selection.
fn clear(surface: &Surface, id: NodeId) {
    let changed = surface
        .selection
        .areas
        .borrow_mut()
        .get_mut(&id)
        .is_some_and(|a| a.model.clear());
    if changed && let Some(area) = view_of(surface, id) {
        apply(surface, id, &area, &Texts::default());
    }
}

// --- Drawing ------------------------------------------------------------------------

/// Shows area `id`'s selection: each text's range, the keyboard focus
/// while there is one.
fn apply(surface: &Surface, id: NodeId, area: &NshView, texts: &Texts) {
    let (ranges, empty, old, kept) = {
        let mut areas = surface.selection.areas.borrow_mut();
        let Some(a) = areas.get_mut(&id) else { return };
        let ranges = a.model.ranges(texts);
        let kept = a.kept.changed(&a.model);
        (
            ranges,
            a.model.is_empty(),
            std::mem::take(&mut a.highlighted),
            kept,
        )
    };
    if let Some(nodes) = kept {
        surface.control(|c| {
            c.keep_rendered(
                nodes
                    .into_iter()
                    .filter_map(|k| k.try_into().ok())
                    .collect(),
            )
        });
    }
    let mut highlighted = Vec::with_capacity(ranges.len());
    let mut drawn = Vec::with_capacity(ranges.len());
    for (i, range) in ranges {
        let view = &texts.items[i].view;
        let range = Some((range.start, range.end));
        if std::mem::replace(&mut view.state_mut().area_selection, range) != range {
            view.queue_draw();
        }
        highlighted.push(view.downgrade());
        drawn.push(view.clone());
    }
    unhighlight(&old, &drawn);
    if let Some(a) = surface.selection.areas.borrow_mut().get_mut(&id) {
        a.highlighted = highlighted;
    }
    // No borrows held: focus changes run the focus controllers, which may
    // clear other selections.
    if empty {
        area.set_focusable(false);
    } else if !area.has_focus() {
        area.set_focusable(true);
        area.grab_focus();
    }
    report(surface, id, area, texts);
}

/// Reports area `id`'s selected text and its ends to its
/// `onSelectionChange` when they changed (no borrows held: the handler may run a batch).
fn report(surface: &Surface, id: NodeId, area: &NshView, texts: &Texts) {
    if !area.state().events.contains(EventKind::SelectionChange) {
        return;
    }
    let active_drag = surface
        .selection
        .drag
        .borrow()
        .as_ref()
        .is_some_and(|d| d.area == id && d.selecting);
    let (text, start, ends, dragging) = {
        let mut areas = surface.selection.areas.borrow_mut();
        let Some(a) = areas.get_mut(&id) else { return };
        let (text, start, ends, dragging) = if a.model.is_empty() {
            (String::new(), 0, None, false)
        } else {
            let text = a.model.text(texts);
            let dragging = !text.is_empty() && active_drag;
            (
                text,
                a.model.start_offset(texts),
                a.model.ends(texts),
                dragging,
            )
        };
        if text == a.reported && ends == a.reported_ends && dragging == a.reported_dragging {
            return;
        }
        a.reported.clone_from(&text);
        a.reported_ends = ends;
        a.reported_dragging = dragging;
        (text, start, ends, dragging)
    };
    let mut fields = vec![
        ("text", PayloadValue::Str(text)),
        ("start", PayloadValue::Number(f64::from(start))),
        ("dragging", PayloadValue::Bool(dragging)),
    ];
    // The core places them in list items.
    if let Some(ends) = ends {
        fields.extend(nsh_core::selection::end_fields(ends));
    }
    surface.event(id, EventKind::SelectionChange, EventPayload::Map(fields));
}

/// Takes the highlight off the texts of `old` that are not in `keep`.
fn unhighlight(old: &[glib::WeakRef<NshView>], keep: &[NshView]) {
    for view in old.iter().filter_map(glib::WeakRef::upgrade) {
        if !keep.contains(&view) && view.state_mut().area_selection.take().is_some() {
            view.queue_draw();
        }
    }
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

/// Whether a view between text `view` and its area (the area included)
/// sets a cursor: as CSS inherits `cursor`, the texts inside show it, not
/// the I-beam.
pub(crate) fn cursor_above(view: &NshView) -> bool {
    let mut current = view.parent_view();
    while let Some(v) = current {
        let s = v.state();
        if s.style.cursor != nsh_core::Cursor::Auto {
            return true;
        }
        if s.props.selectable_view {
            return false;
        }
        drop(s);
        current = v.parent_view();
    }
    false
}

#[cfg(test)]
mod tests {
    use nsh_base::text_view;
    use nsh_core::prelude::*;

    use super::*;
    use crate::gtk_test::{run, show, surface, wait_until};

    /// Ordered items with nested bullets: every marker is generated chrome.
    const DOC: &str = "\
1. **one**
   - alpha
   - beta
2. **two**
   - gamma
   - delta
3. **three**
   - eps
4. **four** tail
";

    #[component]
    fn Doc() -> impl IntoElement {
        view()
            .w(px(600.0))
            .p(px(20.0))
            .child(text_view().selectable(true).markdown(DOC))
    }

    /// A drag from the second item into the fourth highlights the items'
    /// texts only: no list marker, nested or not, before or inside the
    /// range, draws a highlight.
    #[test]
    fn a_drag_across_list_items_never_highlights_their_markers() {
        run(|| {
            let surface = surface();
            surface.start(nsh_engine::EngineConfig::new(nsh_engine::Root::of::<Doc>()));
            let window = show(&surface);
            window.set_default_size(700, 400);
            let views =
                || -> Vec<NshView> { surface.mounter.borrow().views.values().cloned().collect() };
            let text_of = |v: &NshView| v.state().text.as_ref().map(|t| t.text.text.to_string());
            let find = |s: &str| {
                views()
                    .into_iter()
                    .find(|v| text_of(v).as_deref() == Some(s) && v.is_mapped())
            };
            assert!(wait_until(
                || find("two").is_some() && find("four tail").is_some()
            ));
            // Laid out at the window's size.
            wait_until(|| false);
            let (two, four) = (find("two").unwrap(), find("four tail").unwrap());
            let area = area_of(&two).expect("the TextView is a selectable view");
            let at = |v: &NshView, dx: f32| {
                let c = v.state().text.as_ref().unwrap().content;
                let p = v
                    .compute_point(
                        &surface.root,
                        &graphene::Point::new(c.origin.x.0 + dx, c.origin.y.0 + 5.0),
                    )
                    .unwrap();
                (p.x(), p.y())
            };
            let (from, to) = (at(&two, 1.0), at(&four, 20.0));
            begin(
                &surface,
                &area,
                from,
                0.0,
                gdk::ModifierType::empty(),
                false,
            );
            assert!(dragged(&surface, to.0, to.1));
            released(&surface);
            let mut lit: Vec<String> = views()
                .iter()
                .filter(|v| v.state().area_selection.is_some())
                .filter_map(text_of)
                .collect();
            lit.sort();
            assert_eq!(lit, ["delta", "eps", "four tail", "gamma", "three", "two"]);
        });
    }

    /// A JS responder granted inside the area the mouse selects in (an app
    /// scroll bar's thumb over a `TextView`) ends the drag and clears the
    /// selection, as on macOS; one around the area leaves it be.
    #[test]
    fn a_responder_inside_the_area_stops_its_selection() {
        run(|| {
            let surface = surface();
            surface.start(nsh_engine::EngineConfig::new(nsh_engine::Root::of::<Doc>()));
            let window = show(&surface);
            window.set_default_size(700, 400);
            let views =
                || -> Vec<NshView> { surface.mounter.borrow().views.values().cloned().collect() };
            let find = |s: &str| {
                views().into_iter().find(|v| {
                    v.state()
                        .text
                        .as_ref()
                        .map(|t| t.text.text.to_string())
                        .as_deref()
                        == Some(s)
                        && v.is_mapped()
                })
            };
            assert!(wait_until(
                || find("two").is_some() && find("four tail").is_some()
            ));
            wait_until(|| false);
            let (two, four) = (find("two").unwrap(), find("four tail").unwrap());
            let area = area_of(&two).expect("the TextView is a selectable view");
            let at = |v: &NshView, dx: f32| {
                let c = v.state().text.as_ref().unwrap().content;
                let p = v
                    .compute_point(
                        &surface.root,
                        &graphene::Point::new(c.origin.x.0 + dx, c.origin.y.0 + 5.0),
                    )
                    .unwrap();
                (p.x(), p.y())
            };
            let (from, to) = (at(&two, 1.0), at(&four, 20.0));
            let select = || {
                begin(
                    &surface,
                    &area,
                    from,
                    0.0,
                    gdk::ModifierType::empty(),
                    false,
                );
                assert!(dragged(&surface, to.0, to.1));
            };
            select();
            responder_granted(&surface, &surface.root);
            assert!(selected_text(&surface, area.id()).is_some());
            released(&surface);

            select();
            responder_granted(&surface, &four);
            assert!(selected_text(&surface, area.id()).is_none());
            assert!(!dragged(&surface, from.0, from.1));
            released(&surface);
            assert!(selected_text(&surface, area.id()).is_none());
        });
    }

    /// A card's text: a short first paragraph with a link, then a long
    /// one that wraps over several lines, in a padded card in a scroll view.
    const CARD: &str = "\
Merge [noop#393](https://example.com/393) now?

The allow list is saved with one click. The Worker checks every address before it saves the list, and the change reaches every machine after the next deploy, so nothing breaks while it rolls out.
";

    #[component]
    fn Card() -> impl IntoElement {
        scroll().w(px(320.0)).h(px(380.0)).child(
            view().p(px(24.0)).child(
                view().p(px(16.0)).child(
                    text_view()
                        .selectable(true)
                        .line_height(px(30.0))
                        .markdown(CARD),
                ),
            ),
        )
    }

    /// A press on a character of the second paragraph, where it is drawn,
    /// starts the selection at that character.
    #[test]
    fn a_press_in_a_later_paragraph_selects_from_the_character_under_it() {
        run(|| {
            let surface = surface();
            surface.start(nsh_engine::EngineConfig::new(nsh_engine::Root::of::<Card>()));
            let window = show(&surface);
            window.set_default_size(400, 400);
            let views =
                || -> Vec<NshView> { surface.mounter.borrow().views.values().cloned().collect() };
            let find = |prefix: &str| {
                views().into_iter().find(|v| {
                    v.is_mapped()
                        && v.state()
                            .text
                            .as_ref()
                            .is_some_and(|t| t.text.text.starts_with(prefix))
                })
            };
            assert!(wait_until(|| find("The allow").is_some()));
            wait_until(|| false);
            let para = find("The allow").unwrap();
            let area = area_of(&para).expect("the TextView is a selectable view");
            let text = para.state().text.as_ref().unwrap().text.text.to_string();
            let start = text.find("Worker").unwrap() as u32;
            // Where the characters are drawn, in the root's coordinates.
            let at = |offset: u32| {
                let s = para.state();
                let drawn = s.text.as_ref().unwrap();
                let layout = drawn.layout.downcast::<LinuxLayout>().unwrap();
                let mut rects = Vec::new();
                layout.range_rects(offset..offset + 1, &mut rects);
                let r = rects[0];
                let c = drawn.content.origin;
                let p = para
                    .compute_point(
                        &surface.root,
                        &graphene::Point::new(
                            c.x.0 + r.origin.x.0 + 1.0,
                            c.y.0 + r.origin.y.0 + r.size.height.0 / 2.0,
                        ),
                    )
                    .unwrap();
                (p.x(), p.y())
            };
            let (from, to) = (at(start), at(start + 5));
            begin(
                &surface,
                &area,
                from,
                0.0,
                gdk::ModifierType::empty(),
                false,
            );
            assert!(dragged(&surface, to.0, to.1));
            released(&surface);
            let (_, selected) = selected_text(&surface, area.id()).expect("a selection");
            assert_eq!(selected, "Worke");
        });
    }

    /// In a window of the app's own the pointer's points are in that
    /// window's root view, not the surface's: a press still selects the
    /// character under it. The card's padded view stands in for the
    /// window's root, offset from the surface's.
    #[test]
    fn a_press_in_a_window_of_the_apps_own_selects_under_it() {
        run(|| {
            let surface = surface();
            surface.start(nsh_engine::EngineConfig::new(nsh_engine::Root::of::<Card>()));
            let window = show(&surface);
            window.set_default_size(400, 400);
            let views =
                || -> Vec<NshView> { surface.mounter.borrow().views.values().cloned().collect() };
            let find = |prefix: &str| {
                views().into_iter().find(|v| {
                    v.is_mapped()
                        && v.state()
                            .text
                            .as_ref()
                            .is_some_and(|t| t.text.text.starts_with(prefix))
                })
            };
            assert!(wait_until(|| find("The allow").is_some()));
            wait_until(|| false);
            let para = find("The allow").unwrap();
            let area = area_of(&para).expect("the TextView is a selectable view");
            let text = para.state().text.as_ref().unwrap().text.text.to_string();
            let start = text.find("Worker").unwrap() as u32;
            let window_root = area.parent_view().expect("the card");
            crate::input::set_event_root(&surface, Some(window_root.clone()));
            // Where the characters are drawn, in the root's coordinates.
            let at = |offset: u32| {
                let s = para.state();
                let drawn = s.text.as_ref().unwrap();
                let layout = drawn.layout.downcast::<LinuxLayout>().unwrap();
                let mut rects = Vec::new();
                layout.range_rects(offset..offset + 1, &mut rects);
                let r = rects[0];
                let c = drawn.content.origin;
                let p = para
                    .compute_point(
                        &window_root,
                        &graphene::Point::new(
                            c.x.0 + r.origin.x.0 + 1.0,
                            c.y.0 + r.origin.y.0 + r.size.height.0 / 2.0,
                        ),
                    )
                    .unwrap();
                (p.x(), p.y())
            };
            let (from, to) = (at(start), at(start + 5));
            begin(
                &surface,
                &area,
                from,
                0.0,
                gdk::ModifierType::empty(),
                false,
            );
            assert!(dragged(&surface, to.0, to.1));
            released(&surface);
            let (_, selected) = selected_text(&surface, area.id()).expect("a selection");
            assert_eq!(selected, "Worke");
        });
    }
}
