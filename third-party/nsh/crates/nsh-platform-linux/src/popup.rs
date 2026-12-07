//! Anchored overlays shown past the edges of their window
//! ([`nsh_core::ViewProps::beyond_root`]): each
//! in a popover of its own, a popup surface the compositor places against
//! the overlay's anchor in the window (an `xdg_popup` on Wayland, an
//! override-redirect window on X11), flipping or sliding it to keep it on
//! screen as the system's menus are.
//!
//! A Wayland client knows neither where its window is on screen nor the
//! work area, so the core does not place these overlays: it lays each out
//! in the room of the display the window is on and puts it on its side of
//! its anchor as if nothing were in the way
//! ([`nsh_core::Core::set_root_overlay_room`]). The popover goes against the
//! same anchor on the same side, and where the compositor put it (the side
//! it flipped to included) goes back to the core
//! ([`nsh_core::Core::set_overlay_placed`]), which moves the overlay's frame
//! there and tells `onPosition`.
//!
//! The overlay's view stays in its window's tree, at its frame in the root
//! view's coordinates, past the root's edges: picking, focus, the keyboard
//! and accessibility go on as for any view of the window. Only its drawing
//! moves: the root view's snapshot records the overlay's render node aside
//! ([`capture`]) instead of drawing it into the window, and the popover's
//! [`PopupPainter`] draws that node, the overlay's own `boxShadow` on a
//! see-through surface around it (the popover's themed frame, shadow and
//! arrow are taken off, [`POPUP_CSS`]). The popover's input region is the
//! overlay's frame: presses on the shadow go to whatever is below. Input
//! on the popup goes to the window's root view at the same point
//! ([`root_point`]). The popover does not take the keyboard (it is not
//! `autohide`), so the window keeps it.
//!
//! An X server without a compositing manager cannot show a see-through
//! surface: there the overlays stay inside their window, placed by the
//! core in the root view as before ([`sync`] follows
//! `gdk::Display::is_composited`).

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gtk4::{self as gtk, cairo, gdk, glib, graphene, gsk, prelude::*, subclass::prelude::*};
use nsh_core::{
    Bounds, NodeId, Point, Points, ROOT_ID, Size,
    geometry::{point, px, size},
    overlay::Placement,
};

use crate::{surface::Surface, view::NshView};

/// The popover's own theme taken off: no frame, background, shadow, arrow
/// or padding around what the overlay draws.
const POPUP_CSS: &str = "popover.nsh-popup, popover.nsh-popup > contents {
    background: none;
    border: none;
    border-radius: 0;
    box-shadow: none;
    margin: 0;
    padding: 0;
    min-width: 0;
    min-height: 0;
}
popover.nsh-popup > arrow { min-width: 0; min-height: 0; }";

/// Room around the overlay's frame for what its children draw past it
/// in motion (a submenu's row scaled as it shows), beyond its own shadows.
const MOTION_ROOM: f32 = 12.0;

thread_local! {
    /// Every open popup of this thread: input on a popup surface finds its
    /// root view through it ([`root_point`]).
    static OPEN: RefCell<Vec<Rc<Popup>>> = const { RefCell::new(Vec::new()) };
    /// [`POPUP_CSS`] was given to the display.
    static STYLED: Cell<bool> = const { Cell::new(false) };
}

/// A surface's overlays shown beyond their windows.
#[derive(Default)]
pub(crate) struct Popups {
    /// The room each root view was last given (`None`: its overlays stay
    /// in it), so a batch sends only changes.
    rooms: RefCell<Vec<(NodeId, Option<Size<Points>>)>>,
    /// The toplevels whose losing the focus is a press beyond their root
    /// view while a popup of theirs is open, with the handler.
    watched: RefCell<Vec<(glib::WeakRef<gtk::Window>, glib::SignalHandlerId)>>,
}

impl Popups {
    /// Whether overlays show beyond the windows: with a compositor to
    /// show a see-through popup.
    fn enabled(&self) -> bool {
        gdk::Display::default().is_some_and(|d| d.is_composited())
    }
}

/// An overlay shown in a popover of its own.
struct Popup {
    surface: u64,
    /// The overlay's node and view.
    id: NodeId,
    view: glib::WeakRef<NshView>,
    /// The root view it is in, and that root's node (`ROOT_ID` for the
    /// main window's).
    root: glib::WeakRef<NshView>,
    root_id: NodeId,
    popover: gtk::Popover,
    painter: PopupPainter,
    /// The anchor and size it was last placed for: placed again only when
    /// they change (the frame moving where the compositor put it is the
    /// core taking that place, not a new one).
    request: Cell<Option<(Bounds<Points>, Size<Points>)>>,
    /// The side it was asked to go on.
    asked: Cell<Placement>,
    /// The room around the frame the popup has on each axis.
    margin: Cell<(f32, f32)>,
    /// Where it was last told it went and the size it is shown at, as the
    /// core was told.
    told: Cell<Option<Told>>,
}

/// Where a popup went, the side of its anchor and the size it is shown at
/// ([`nsh_core::Core::set_overlay_placed`]).
type Told = (Point<Points>, Placement, Size<Points>);

/// After each batch: the overlays marked shown beyond their root view get a
/// popup, those no longer marked lose theirs, and each root view's room is
/// given to the core.
pub(crate) fn sync(surface: &Rc<Surface>) {
    let enabled = surface.popups.enabled();
    let mut roots = vec![(ROOT_ID, surface.root.clone())];
    roots.extend(crate::window::roots(surface));
    tell_rooms(surface, &roots, enabled);
    // Closed first: a view that left its root, lost the mark or is gone.
    let shown: Vec<Rc<Popup>> = OPEN.with_borrow(|o| {
        o.iter()
            .filter(|p| p.surface == surface.key())
            .cloned()
            .collect()
    });
    for popup in shown {
        let keep = enabled
            && match (popup.view.upgrade(), popup.root.upgrade()) {
                (Some(view), Some(root)) => {
                    view.parent_view().as_ref() == Some(&root) && shows_beyond(&view)
                }
                _ => false,
            };
        if keep {
            place(&popup);
        } else {
            close(surface, &popup);
        }
    }
    if !enabled {
        return;
    }
    for (root_id, root) in roots {
        if root.native().is_none() {
            continue;
        }
        for view in root.child_views() {
            if !shows_beyond(&view) {
                continue;
            }
            let id = view.state().id;
            let known =
                OPEN.with_borrow(|o| o.iter().any(|p| p.surface == surface.key() && p.id == id));
            if !known {
                open(surface, root_id, &root, &view);
            }
        }
    }
}

/// Whether `view` is an overlay the core placed for a popup of its own.
fn shows_beyond(view: &NshView) -> bool {
    let s = view.state();
    s.props.beyond_root && s.props.overlay_anchor.is_some() && !s.style.hidden
}

/// Gives each root view the room of the display its window is on, or none
/// while overlays stay in their windows.
fn tell_rooms(surface: &Surface, roots: &[(NodeId, NshView)], enabled: bool) {
    let mut rooms = surface.popups.rooms.borrow_mut();
    rooms.retain(|(id, _)| roots.iter().any(|(r, _)| r == id));
    for (id, root) in roots {
        let room = enabled.then(|| display_room(root)).flatten();
        let at = rooms.iter().position(|(r, _)| r == id);
        let before = at.and_then(|i| rooms[i].1);
        if before == room && (at.is_some() || room.is_none()) {
            continue;
        }
        match at {
            Some(i) => rooms[i].1 = room,
            None => rooms.push((*id, room)),
        }
        let id = *id;
        surface.control(|c| c.set_root_overlay_room(id, room));
    }
}

/// The size of the display `root`'s window is on, once it is on one.
fn display_room(root: &NshView) -> Option<Size<Points>> {
    let gdk_surface = root.native()?.surface()?;
    let monitor = gdk_surface.display().monitor_at_surface(&gdk_surface)?;
    let g = monitor.geometry();
    Some(size(px(g.width() as f32), px(g.height() as f32)))
}

fn open(surface: &Rc<Surface>, root_id: NodeId, root: &NshView, view: &NshView) {
    style_display(root);
    let painter: PopupPainter = glib::Object::new();
    let popover = gtk::Popover::new();
    popover.add_css_class("nsh-popup");
    popover.set_has_arrow(false);
    // Not modal: it takes neither the keyboard nor a grab, so the window
    // keeps the focus, and it hides only when the core hides it.
    popover.set_autohide(false);
    popover.set_cascade_popdown(false);
    popover.set_can_focus(false);
    // Its alignment is the overlay's start as the core placed it, which is
    // already mirrored in a right-to-left layout.
    popover.set_direction(gtk::TextDirection::Ltr);
    popover.set_child(Some(&painter));
    popover.set_parent(root);
    let popup = Rc::new(Popup {
        surface: surface.key(),
        id: view.state().id,
        view: view.downgrade(),
        root: root.downgrade(),
        root_id,
        popover: popover.clone(),
        painter,
        request: Cell::new(None),
        asked: Cell::new(Placement::Bottom),
        margin: Cell::new((0.0, 0.0)),
        told: Cell::new(None),
    });
    install_input(surface, &popup);
    let weak = Rc::downgrade(&popup);
    popover.connect_realize(move |popover| {
        let Some(gdk_surface) = popover.surface() else {
            return;
        };
        let weak = weak.clone();
        gdk_surface.connect_layout(move |_, _, _| {
            if let Some(popup) = weak.upgrade() {
                placed(&popup);
            }
        });
    });
    OPEN.with_borrow_mut(|o| o.push(popup.clone()));
    watch_focus(surface, root);
    place(&popup);
    popover.popup();
    // The window no longer draws it.
    root.queue_draw();
}

fn close(surface: &Surface, popup: &Rc<Popup>) {
    OPEN.with_borrow_mut(|o| o.retain(|p| !Rc::ptr_eq(p, popup)));
    popup.popover.popdown();
    popup.popover.unparent();
    // Drawn in the window again while it stays there.
    if let Some(root) = popup.root.upgrade() {
        root.queue_draw();
    }
    let any = OPEN.with_borrow(|o| o.iter().any(|p| p.surface == surface.key()));
    if !any {
        for (window, handler) in surface.popups.watched.take() {
            if let Some(window) = window.upgrade() {
                window.disconnect(handler);
            }
        }
    }
}

/// Puts `popup` against its overlay's anchor, on the side the core chose,
/// where the core put the overlay, when its anchor or size changed.
fn place(popup: &Popup) {
    let Some(view) = popup.view.upgrade() else {
        return;
    };
    let s = view.state();
    let Some(anchor) = s.props.overlay_anchor else {
        return;
    };
    let frame = s.frame;
    let (mx, my) = margin(&s);
    drop(s);
    // The drawing follows the frame wherever the core put it.
    popup.margin.set((mx, my));
    popup
        .painter
        .set_offset(mx - frame.origin.x.0, my - frame.origin.y.0);
    popup.painter.set_size(
        (frame.size.width.0 + mx * 2.0).ceil() as i32,
        (frame.size.height.0 + my * 2.0).ceil() as i32,
    );
    let request = Some((anchor.bounds, frame.size));
    if popup.request.get() == request {
        return;
    }
    popup.request.set(request);
    popup.asked.set(anchor.placement);
    let (rect, offset) = layout(anchor.bounds, anchor.placement, frame, (mx, my));
    let p = &popup.popover;
    match anchor.placement {
        Placement::Top | Placement::Bottom => {
            p.set_halign(gtk::Align::Start);
            p.set_valign(gtk::Align::Fill);
        }
        Placement::Left | Placement::Right => {
            p.set_valign(gtk::Align::Start);
            p.set_halign(gtk::Align::Fill);
        }
    }
    p.set_position(match anchor.placement {
        Placement::Top => gtk::PositionType::Top,
        Placement::Bottom => gtk::PositionType::Bottom,
        Placement::Left => gtk::PositionType::Left,
        Placement::Right => gtk::PositionType::Right,
    });
    p.set_pointing_to(Some(&rect));
    p.set_offset(offset.0, offset.1);
    p.present();
}

/// The anchor rectangle and offset that put a popup of `frame` (in the
/// root view's coordinates, `margin` around it) where the core placed it
/// against `anchor` on side `placement`, with the popover's start aligned
/// with the rectangle's start. The gap to the anchor is in the rectangle,
/// so a compositor that flips the popup to the other side keeps it.
fn layout(
    anchor: Bounds<Points>,
    placement: Placement,
    frame: Bounds<Points>,
    (mx, my): (f32, f32),
) -> (gdk::Rectangle, (i32, i32)) {
    let (ax, ay) = (anchor.origin.x.0, anchor.origin.y.0);
    let (aw, ah) = (anchor.size.width.0, anchor.size.height.0);
    let (left, top) = (frame.origin.x.0 - mx, frame.origin.y.0 - my);
    let right = frame.origin.x.0 + frame.size.width.0 + mx;
    let bottom = frame.origin.y.0 + frame.size.height.0 + my;
    // The rectangle grown by the gap toward the popup's side (shrunk when
    // the popup's margin reaches over the anchor), at least a point.
    let (x, y, w, h) = match placement {
        Placement::Bottom => {
            let h = ah + (top - (ay + ah));
            (ax, ay, aw, h)
        }
        Placement::Top => {
            let gap = ay - bottom;
            (ax, ay - gap, aw, ah + gap)
        }
        Placement::Right => {
            let w = aw + (left - (ax + aw));
            (ax, ay, w, ah)
        }
        Placement::Left => {
            let gap = ax - right;
            (ax - gap, ay, aw + gap, ah)
        }
    };
    // What the rectangle could not take of a gap (a margin past the
    // anchor's far side) goes in the offset.
    let (w, dx) = if w < 1.0 { (1.0, w - 1.0) } else { (w, 0.0) };
    let (h, dy) = if h < 1.0 { (1.0, h - 1.0) } else { (h, 0.0) };
    let (x, y) = match placement {
        Placement::Top => (x, y - dy),
        Placement::Left => (x - dx, y),
        _ => (x, y),
    };
    let (ox, oy) = match placement {
        Placement::Bottom => (left - ax, dy),
        Placement::Top => (left - ax, -dy),
        Placement::Right => (dx, top - ay),
        Placement::Left => (-dx, top - ay),
    };
    (
        gdk::Rectangle::new(
            x.round() as i32,
            y.round() as i32,
            w.round().max(1.0) as i32,
            h.round().max(1.0) as i32,
        ),
        (ox.round() as i32, oy.round() as i32),
    )
}

/// The room around overlay `s`'s frame its popup has on each axis: its
/// shadows' and outline's reach, the same on both sides so a flipped popup
/// keeps its gap, and room for motion.
fn margin(s: &crate::view::ViewState) -> (f32, f32) {
    let mut x: f32 = 0.0;
    let mut y: f32 = 0.0;
    let outline = s.style.outline;
    if outline.is_visible() {
        let o = (outline.offset + outline.width).0.max(0.0);
        x = x.max(o);
        y = y.max(o);
    }
    if let Some(e) = &s.style.effects {
        for b in e.box_shadows.iter().filter(|b| !b.inset && b.is_visible()) {
            let reach = b.spread.0 + 1.5 * b.blur.0.max(0.0);
            x = x.max(b.offset_x.0.abs() + reach);
            y = y.max(b.offset_y.0.abs() + reach);
        }
    }
    ((x + MOTION_ROOM).ceil(), (y + MOTION_ROOM).ceil())
}

/// The compositor placed `popup`: where its overlay went (the side it
/// flipped to included) goes to the core, and the popup takes the pointer
/// only over the overlay's frame.
fn placed(popup: &Popup) {
    let (Some(root), Some(view)) = (popup.root.upgrade(), popup.view.upgrade()) else {
        return;
    };
    let Some(gdk_surface) = popup.popover.surface() else {
        return;
    };
    let Ok(gdk_popup) = gdk_surface.clone().downcast::<gdk::Popup>() else {
        return;
    };
    let Some(native) = root.native() else {
        return;
    };
    // The root view's origin on its window's surface, and the painter's on
    // the popup's.
    let (nx, ny) = native.surface_transform();
    let Some(root_at) = root.compute_point(&native, &graphene::Point::new(0.0, 0.0)) else {
        return;
    };
    let (px_, py_) = popup.popover.surface_transform();
    let Some(painter_at) = popup
        .painter
        .compute_point(&popup.popover, &graphene::Point::new(0.0, 0.0))
    else {
        return;
    };
    let (mx, my) = popup.margin.get();
    let x =
        gdk_popup.position_x() as f32 + px_ as f32 + painter_at.x() + mx - nx as f32 - root_at.x();
    let y =
        gdk_popup.position_y() as f32 + py_ as f32 + painter_at.y() + my - ny as f32 - root_at.y();
    let side = |g: gdk::Gravity, vertical: bool| {
        use gdk::Gravity as G;
        match vertical {
            true => match g {
                G::SouthWest | G::South | G::SouthEast => Placement::Bottom,
                _ => Placement::Top,
            },
            false => match g {
                G::NorthEast | G::East | G::SouthEast => Placement::Right,
                _ => Placement::Left,
            },
        }
    };
    let vertical = !popup.asked.get().is_horizontal();
    let placement = side(gdk_popup.rect_anchor(), vertical);
    let origin = point(px(x.round()), px(y.round()));
    // The compositor shrinks a popup the screen has no room for
    // (`resize_x`, `resize_y`): the frame's share of what it gave is the
    // overlay's room there. The popover lays the painter out from the
    // surface's start whichever side was cut, so the frame keeps what is
    // past its start: a cut that takes only the margin on one side (a
    // shadow reaching past the screen's edge) leaves the frame whole, and
    // counting both margins would shrink the overlay again on every
    // configure.
    let frame = view.state().frame;
    let shown = size(
        px(room(
            gdk_surface.width() as f32,
            painter_at.x(),
            mx,
            frame.size.width.0,
        )),
        px(room(
            gdk_surface.height() as f32,
            painter_at.y(),
            my,
            frame.size.height.0,
        )),
    );
    if popup.told.get() != Some((origin, placement, shown)) {
        popup.told.set(Some((origin, placement, shown)));
        if let Some(surface) = Surface::by_key(popup.surface) {
            let id = popup.id;
            surface.control(|c| c.set_overlay_placed(id, origin, placement, shown));
        }
    }
    // The shadow lets the pointer through: only the frame takes it.
    let rect = cairo::RectangleInt::new(
        (px_ as f32 + painter_at.x() + mx).round() as i32,
        (py_ as f32 + painter_at.y() + my).round() as i32,
        frame.size.width.0.ceil() as i32,
        frame.size.height.0.ceil() as i32,
    );
    // After GTK's own region for the popover, which it sets as it lays
    // the popover out.
    let gdk_surface = gdk_surface.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(s) = gdk_surface.upgrade() {
            s.set_input_region(Some(&cairo::Region::create_rectangle(&rect)));
        }
    });
}

/// The length of an overlay's frame (`frame` long, `margin` past the
/// painter's start at `painter_at`) a popup surface `surface` long shows.
fn room(surface: f32, painter_at: f32, margin: f32, frame: f32) -> f32 {
    (surface - painter_at - margin).min(frame)
}

/// Input on `popup`'s surface goes to its root view's input, as if it
/// happened there.
fn install_input(surface: &Rc<Surface>, popup: &Rc<Popup>) {
    let legacy = gtk::EventControllerLegacy::new();
    legacy.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(surface);
    let root = popup.root.clone();
    let main = popup.root_id == ROOT_ID;
    legacy.connect_event(move |_, event| {
        let (Some(surface), Some(root)) = (weak.upgrade(), root.upgrade()) else {
            return glib::Propagation::Proceed;
        };
        crate::input::popup_event(&surface, (!main).then_some(&root), event)
    });
    popup.popover.add_controller(legacy);
    let motion = gtk::EventControllerMotion::new();
    let weak = Rc::downgrade(surface);
    motion.connect_leave(move |_| {
        if let Some(surface) = weak.upgrade() {
            crate::input::pointer_left(&surface);
        }
    });
    popup.popover.add_controller(motion);
}

/// `event`'s position in `root`'s coordinates when it happened on a popup
/// of one of `root`'s overlays.
pub(crate) fn root_point(root: &NshView, event: &gdk::Event) -> Option<(f32, f32)> {
    let (x, y) = event.position()?;
    let target = event.surface()?;
    let popup = OPEN.with_borrow(|o| {
        o.iter()
            .find(|p| {
                p.popover.surface().as_ref() == Some(&target)
                    && p.root.upgrade().as_ref() == Some(root)
            })
            .cloned()
    })?;
    let (sx, sy) = popup.popover.surface_transform();
    let p = popup.popover.compute_point(
        &popup.painter,
        &graphene::Point::new((x - sx) as f32, (y - sy) as f32),
    )?;
    let (ox, oy) = popup.painter.offset();
    Some((p.x() - ox, p.y() - oy))
}

/// Whether any popup is open on this thread: the root views' drawing
/// checks no more otherwise.
pub(crate) fn any_open() -> bool {
    OPEN.with_borrow(|o| !o.is_empty())
}

/// While `parent` (a root view) draws its children: `child`, an overlay
/// with a popup of its own, is drawn into that popup instead (its render
/// node, which GTK keeps while it does not change, recorded aside).
pub(crate) fn capture(parent: &NshView, child: &gtk::Widget) -> bool {
    let Some(view) = child.downcast_ref::<NshView>() else {
        return false;
    };
    let popup = OPEN.with_borrow(|o| {
        o.iter()
            .find(|p| p.view.upgrade().as_ref() == Some(view))
            .cloned()
    });
    let Some(popup) = popup else {
        return false;
    };
    let aside = gtk::Snapshot::new();
    parent.snapshot_child(child, &aside);
    popup.painter.set_node(aside.to_node());
    true
}

/// A press beyond the root views of `surface`'s windows (its window lost
/// the focus to another app or window): their overlays watching presses
/// hear `onPressOutside`. Where the pointer went is not known: a point
/// past any overlay.
fn press_beyond(surface: &Surface, window: &gtk::Window) {
    let roots: Vec<NodeId> = OPEN.with_borrow(|o| {
        o.iter()
            .filter(|p| p.surface == surface.key())
            .filter(|p| {
                p.root.upgrade().and_then(|r| r.root()).is_some_and(|r| {
                    r.upcast_ref::<gtk::Widget>() == window.upcast_ref::<gtk::Widget>()
                })
            })
            .map(|p| p.root_id)
            .collect()
    });
    let far = point(px(-1.0e6), px(-1.0e6));
    for id in roots {
        surface.control(|c| c.press_beyond_root_of(id, far));
    }
}

/// Watches the toplevel of `root` losing the focus while popups are open.
fn watch_focus(surface: &Rc<Surface>, root: &NshView) {
    let Some(window) = root.root().and_downcast::<gtk::Window>() else {
        return;
    };
    let mut watched = surface.popups.watched.borrow_mut();
    if watched
        .iter()
        .any(|(w, _)| w.upgrade().as_ref() == Some(&window))
    {
        return;
    }
    let weak = Rc::downgrade(surface);
    let handler = window.connect_is_active_notify(move |window| {
        if !window.is_active()
            && let Some(surface) = weak.upgrade()
        {
            press_beyond(&surface, window);
        }
    });
    watched.push((window.downgrade(), handler));
}

/// Gives the display the style that takes the popover's theme off, once.
fn style_display(root: &NshView) {
    if STYLED.get() {
        return;
    }
    STYLED.set(true);
    let provider = gtk::CssProvider::new();
    provider.load_from_string(POPUP_CSS);
    gtk::style_context_add_provider_for_display(
        &root.display(),
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2,
    );
}

/// A popup's content: the render node of the overlay its root view
/// recorded, moved to the popup's origin.
mod imp {
    use super::*;

    #[derive(Default)]
    pub(crate) struct PopupPainter {
        pub(super) node: RefCell<Option<gsk::RenderNode>>,
        /// Where the root view's origin is in the painter.
        pub(super) offset: Cell<(f32, f32)>,
        pub(super) size: Cell<(i32, i32)>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PopupPainter {
        const NAME: &'static str = "NshPopupPainter";
        type Type = super::PopupPainter;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for PopupPainter {}

    impl WidgetImpl for PopupPainter {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let (w, h) = self.size.get();
            let v = match orientation {
                gtk::Orientation::Horizontal => w,
                _ => h,
            };
            // Any size down to none: a compositor that shrinks the popup
            // (a list taller than the screen) gets a popover that takes
            // it, where GTK would take a popover down whose minimum the
            // surface is under. The core then lays the overlay out in it.
            (0, v, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            if let Some(node) = &*self.node.borrow() {
                let (x, y) = self.offset.get();
                snapshot.save();
                snapshot.translate(&graphene::Point::new(x, y));
                snapshot.append_node(node);
                snapshot.restore();
            }
        }
    }
}

glib::wrapper! {
    /// Draws an overlay's render node in its popup.
    pub(crate) struct PopupPainter(ObjectSubclass<imp::PopupPainter>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl PopupPainter {
    fn set_node(&self, node: Option<gsk::RenderNode>) {
        *self.imp().node.borrow_mut() = node;
        self.queue_draw();
    }

    fn offset(&self) -> (f32, f32) {
        self.imp().offset.get()
    }

    fn set_offset(&self, x: f32, y: f32) {
        if self.imp().offset.replace((x, y)) != (x, y) {
            self.queue_draw();
        }
    }

    fn set_size(&self, w: i32, h: i32) {
        if self.imp().size.replace((w, h)) != (w, h) {
            self.queue_resize();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Points> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn a_cut_in_the_margin_leaves_the_frame_its_room() {
        // A 44-point menu with 66 points of shadow round it, its surface
        // 13 short where the shadow reached past the screen's edge: the
        // frame is whole, so the overlay keeps its room (it shrank by 13
        // on every configure when both margins were taken off).
        assert_eq!(room(163.0, 0.0, 66.0, 44.0), 44.0);
        assert_eq!(room(176.0, 0.0, 66.0, 44.0), 44.0);
    }

    #[test]
    fn a_cut_past_the_margin_takes_from_the_frame() {
        // 300 points of menu where the screen has room for 200 of surface.
        assert_eq!(room(200.0, 0.0, 66.0, 300.0), 134.0);
    }

    #[test]
    fn a_popup_goes_where_the_core_placed_its_overlay_and_keeps_its_gap_flipped() {
        // A trigger at (100, 50) 80 × 30; the menu 8 below it, 120 × 60,
        // with 20 of room around it.
        let anchor = rect(100.0, 50.0, 80.0, 30.0);
        let frame = rect(100.0, 88.0, 120.0, 60.0);
        let (r, o) = layout(anchor, Placement::Bottom, frame, (20.0, 20.0));
        // The popup's top (68) is the rectangle's bottom: grown by the gap
        // less the margin (it reaches 12 over the trigger).
        assert_eq!((r.x(), r.y(), r.width(), r.height()), (100, 50, 80, 18));
        assert_eq!(o, (-20, 0));
        // Above: the popup's bottom (50 - 8 + 20 = 62) is the rectangle's
        // top.
        let frame = rect(100.0, -18.0, 120.0, 60.0);
        let (r, o) = layout(anchor, Placement::Top, frame, (20.0, 20.0));
        assert_eq!((r.y(), r.y() + r.height()), (62, 80));
        assert_eq!(o, (-20, 0));
        // Beside, at the trigger's top.
        let frame = rect(184.0, 50.0, 120.0, 60.0);
        let (r, o) = layout(anchor, Placement::Right, frame, (10.0, 10.0));
        assert_eq!((r.x(), r.x() + r.width()), (100, 174));
        assert_eq!(o, (0, -10));
    }
}
