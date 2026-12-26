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
//! A popup shows only while its window does, from the frame after the
//! window mapped ([`watch`]). GTK maps a popover by waiting for the
//! compositor to place it, in a loop that serves nothing else, and a
//! compositor may leave a popup of a window it does not show yet without an
//! answer (sway does): a popover still visible as its window mapped again,
//! or one opened while it was hidden, blocked the app for good. The overlay
//! stays open to the core meanwhile, and gets its popup back with the
//! window. GTK's own menus wait for that frame too ([`popup_menu`]), and
//! close with their window ([`close_menus`]).
//!
//! The compositor may also take a popup down by itself: sway does as the
//! window loses the focus, to another workspace included. That closes no
//! overlay (the core hears of a press outside, and the app may keep it
//! open), so the popup shows again as the window gets the focus back
//! ([`watch_focus`]).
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

/// The popover is a transparent host for an overlay that draws its own
/// frame. Keep user theme rules for ordinary popovers off this host, and
/// leave the per-popup shadow above the reset.
const POPUP_PRIORITY: u32 = crate::system::STYLE_PRIORITY + 2;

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
    /// The shadow rooms a style was given to the display for
    /// ([`shadow_class`]).
    static SHADOWS: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
}

/// A surface's overlays shown beyond their windows.
#[derive(Default)]
pub(crate) struct Popups {
    /// The room each root view was last given (`None`: its overlays stay
    /// in it), so a batch sends only changes.
    rooms: RefCell<Vec<(NodeId, Option<Size<Points>>)>>,
    /// The toplevels with a popup open, whose focus is watched
    /// ([`watch_focus`]), with the handler.
    watched: RefCell<Vec<(glib::WeakRef<gtk::Window>, glib::SignalHandlerId)>>,
    /// The mapped root views whose window has not drawn since they mapped.
    undrawn: RefCell<Vec<Undrawn>>,
}

/// A root view waiting for its window's first frame.
struct Undrawn {
    root: glib::WeakRef<NshView>,
    /// The window's frame clock, with the `after-paint` handler waiting.
    clock: gdk::FrameClock,
    handler: glib::SignalHandlerId,
    /// GTK's own menus opened meanwhile ([`popup_menu`]).
    menus: Vec<gtk::Popover>,
}

impl Popups {
    /// Whether overlays show beyond the windows: with a compositor to
    /// show a see-through popup.
    fn enabled(&self) -> bool {
        gdk::Display::default().is_some_and(|d| d.is_composited())
    }

    /// Whether `root`'s window shows, so the compositor places its popups.
    fn drawn(&self, root: &NshView) -> bool {
        root.is_mapped()
            && !self
                .undrawn
                .borrow()
                .iter()
                .any(|u| u.root.upgrade().as_ref() == Some(root))
    }

    /// No longer waits for `root`'s first frame: the menus that did.
    fn forget(&self, root: &NshView) -> Vec<gtk::Popover> {
        let gone = self
            .undrawn
            .borrow_mut()
            .extract_if(.., |u| u.root.upgrade().is_none_or(|r| &r == root))
            .collect::<Vec<_>>();
        let mut menus = Vec::new();
        for u in gone {
            u.clock.disconnect(u.handler);
            menus.extend(u.menus);
        }
        menus
    }
}

/// Follows `root`, a root view of `surface`: its overlays' popups show once
/// its window drew a frame, and hide with it.
pub(crate) fn watch(surface: &Rc<Surface>, root: &NshView) {
    let weak = Rc::downgrade(surface);
    root.connect_map(move |root| {
        let (Some(surface), Some(clock)) = (weak.upgrade(), root.frame_clock()) else {
            return;
        };
        surface.popups.forget(root);
        let (weak, view) = (weak.clone(), root.downgrade());
        // Mapped during a frame (a batch taken before the paint), that one
        // still ends, with nothing drawn for the window as mapped now.
        let mapped_in = clock.frame_counter();
        let handler = clock.connect_after_paint(move |clock| {
            let (Some(surface), Some(root)) = (weak.upgrade(), view.upgrade()) else {
                return;
            };
            // Nor does a frame before the compositor configured the window.
            let configured = root
                .native()
                .and_then(|n| n.surface())
                .is_some_and(|s| s.is_mapped());
            if clock.frame_counter() == mapped_in || !configured {
                root.queue_draw();
                return;
            }
            let menus = surface.popups.forget(&root);
            show_popups(&root);
            for menu in menus {
                popup_menu(&surface, &menu);
            }
        });
        surface.popups.undrawn.borrow_mut().push(Undrawn {
            root: root.downgrade(),
            clock,
            handler,
            menus: Vec::new(),
        });
    });
    let weak = Rc::downgrade(surface);
    root.connect_unmap(move |root| {
        for popup in popups_of(root) {
            popup.popover.popdown();
        }
        if let Some(surface) = weak.upgrade() {
            surface.popups.forget(root).iter().for_each(dismiss);
        }
    });
}

/// The open popups of `root`'s overlays.
fn popups_of(root: &NshView) -> Vec<Rc<Popup>> {
    OPEN.with_borrow(|o| {
        o.iter()
            .filter(|p| p.root.upgrade().as_ref() == Some(root))
            .cloned()
            .collect()
    })
}

/// Shows the popups of `root`'s overlays that do not show, its window hidden
/// or the compositor having taken them down meanwhile.
fn show_popups(root: &NshView) {
    for popup in popups_of(root) {
        popup.popover.popup();
    }
}

/// Shows `menu`, one of GTK's own, in its window: as the window draws its
/// first frame when it just mapped, and not at all in a hidden one, where it
/// closes at once.
pub(crate) fn popup_menu(surface: &Surface, menu: &gtk::Popover) {
    let mut undrawn = surface.popups.undrawn.borrow_mut();
    let waiting = undrawn
        .iter_mut()
        .find(|u| u.root.upgrade().is_some_and(|root| menu.is_ancestor(&root)));
    if let Some(waiting) = waiting {
        waiting.menus.push(menu.clone());
        return;
    }
    drop(undrawn);
    if menu.parent().is_some_and(|parent| parent.is_mapped()) {
        menu.popup();
    } else {
        dismiss(menu);
    }
}

/// Closes `menu` ([`popup_menu`]), shown or still waiting for its window.
pub(crate) fn close_menu(surface: &Surface, menu: &gtk::Popover) {
    let waited = surface
        .popups
        .undrawn
        .borrow_mut()
        .iter_mut()
        .any(|u| u.menus.extract_if(.., |m| m == menu).count() > 0);
    if waited {
        dismiss(menu);
    } else {
        menu.popdown();
    }
}

/// Tells that `menu`, which never showed, is closed.
fn dismiss(menu: &gtk::Popover) {
    menu.emit_by_name::<()>("closed", &[]);
}

/// Closes GTK's own menus open in `widget` (context menus, a text field's,
/// the menu bar's, a hosted widget's list), whose window was hidden. GTK
/// closes them itself, but only once the main loop runs: before that the
/// window could show again with one still open.
pub(crate) fn close_menus(widget: &gtk::Widget) {
    fn open(widget: &gtk::Widget, found: &mut Vec<gtk::Popover>) {
        let mut child = widget.first_child();
        while let Some(c) = child {
            if let Some(popover) = c.downcast_ref::<gtk::Popover>()
                && popover.get_visible()
                && !popover.has_css_class("nsh-popup")
            {
                found.push(popover.clone());
            }
            open(&c, found);
            child = c.next_sibling();
        }
    }
    let mut found = Vec::new();
    open(widget, &mut found);
    for popover in found {
        popover.popdown();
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
    /// Part of the gap to its anchor went in the offset, which a flip does
    /// not mirror ([`layout`]).
    rest: Cell<bool>,
    /// It is asked for the other side of the core's, where the compositor
    /// flipped it, until its anchor moves.
    flipped: Cell<Option<Placement>>,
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
    // keeps the focus, and GTK does not close it on a press elsewhere.
    popover.set_autohide(false);
    popover.set_cascade_popdown(false);
    popover.set_can_focus(false);
    // Its alignment is the overlay's start as the core placed it, which is
    // already mirrored in a right-to-left layout.
    popover.set_direction(gtk::TextDirection::Ltr);
    popover.set_child(Some(&painter));
    // The painter draws the overlay's shadow past its edges, in the
    // popover's shadow round its contents ([`shadow_class`]).
    if let Some(contents) = painter.parent() {
        contents.set_overflow(gtk::Overflow::Visible);
    }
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
        rest: Cell::new(false),
        flipped: Cell::new(None),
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
    // Else as the window draws its first frame ([`watch`]).
    if surface.popups.drawn(root) {
        popover.popup();
    }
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
    if popup.margin.replace((mx, my)) != (mx, my) {
        shadow_class(&popup.popover, mx as i32);
    }
    // The painter is the frame; the shadow round it is the popover's
    // ([`shadow_class`]), which the painter draws in past its own edges.
    popup
        .painter
        .set_offset(-frame.origin.x.0, -frame.origin.y.0);
    // At least a point: the compositor takes no popup whose frame is
    // empty (before the overlay is laid out).
    popup.painter.set_size(
        frame.size.width.0.max(1.0).ceil() as i32,
        frame.size.height.0.max(1.0).ceil() as i32,
    );
    let request = Some((anchor.bounds, frame.size));
    if popup.request.get() == request {
        return;
    }
    if popup.request.get().is_some_and(|r| r.0 != anchor.bounds) {
        popup.flipped.set(None);
    }
    popup.request.set(request);
    // Asked again for the side the compositor flipped it to when the
    // offset held part of the gap ([`layout`]).
    let (placement, frame) = match popup.flipped.get() {
        Some(side) if side != anchor.placement => mirror(anchor.bounds, anchor.placement, frame),
        _ => (anchor.placement, frame),
    };
    popup.asked.set(placement);
    // The room is the popup's shadow to the compositor ([`shadow_class`]):
    // it places, flips and slides the frame alone, so the popover's start
    // is the frame's.
    let (rect, offset, rest) = frame_rect(anchor.bounds, placement, frame);
    popup.rest.set(rest);
    let p = &popup.popover;
    match placement {
        Placement::Top | Placement::Bottom => {
            p.set_halign(gtk::Align::Start);
            p.set_valign(gtk::Align::Fill);
        }
        Placement::Left | Placement::Right => {
            p.set_valign(gtk::Align::Start);
            p.set_halign(gtk::Align::Fill);
        }
    }
    p.set_position(match placement {
        Placement::Top => gtk::PositionType::Top,
        Placement::Bottom => gtk::PositionType::Bottom,
        Placement::Left => gtk::PositionType::Left,
        Placement::Right => gtk::PositionType::Right,
    });
    p.set_pointing_to(Some(&rect));
    p.set_offset(offset.0, offset.1);
    p.present();
}

/// The rectangle and offset a popup of `frame` is asked for: its room is
/// shadow to the compositor ([`shadow_class`]), so none of it is counted.
fn frame_rect(
    anchor: Bounds<Points>,
    placement: Placement,
    frame: Bounds<Points>,
) -> (gdk::Rectangle, (i32, i32), bool) {
    layout(anchor, placement, frame, (0.0, 0.0))
}

/// The anchor rectangle and offset that put a popup of `frame` (in the
/// root view's coordinates, `margin` around it) where the core placed it
/// against `anchor` on side `placement`, with the popover's start aligned
/// with the rectangle's start, and whether part of the gap had to go in
/// the offset.
///
/// The rectangle is the anchor shrunk by the same amount at both ends on
/// the placement's axis (the popup's margin less the gap; grown when the
/// gap is the larger), so its far end is the popup's edge on `placement`
/// and its near end the popup's edge on the other side: a compositor that
/// flips the popup keeps the gap. An anchor too short for that keeps a
/// point and the rest goes in the offset, which a Wayland compositor does
/// not mirror when it flips ([`placed`] asks for the other side then).
fn layout(
    anchor: Bounds<Points>,
    placement: Placement,
    frame: Bounds<Points>,
    (mx, my): (f32, f32),
) -> (gdk::Rectangle, (i32, i32), bool) {
    let vertical = !placement.is_horizontal();
    let (a0, alen, c0, clen) = if vertical {
        let (x, y) = (anchor.origin.x.0, anchor.origin.y.0);
        (y, anchor.size.height.0, x, anchor.size.width.0)
    } else {
        let (x, y) = (anchor.origin.x.0, anchor.origin.y.0);
        (x, anchor.size.width.0, y, anchor.size.height.0)
    };
    let (f0, flen, fc, m, mc) = if vertical {
        (
            frame.origin.y.0,
            frame.size.height.0,
            frame.origin.x.0,
            my,
            mx,
        )
    } else {
        (
            frame.origin.x.0,
            frame.size.width.0,
            frame.origin.y.0,
            mx,
            my,
        )
    };
    let after = matches!(placement, Placement::Bottom | Placement::Right);
    let gap = if after {
        f0 - (a0 + alen)
    } else {
        a0 - (f0 + flen)
    };
    let shrink = m - gap;
    let fits = shrink.min(((alen - 1.0) / 2.0).floor());
    let rest = shrink - fits;
    let start = (a0 + fits).round();
    let end = (a0 + alen - fits).round().max(start + 1.0);
    let main = if after { -rest } else { rest };
    // The popover's start is the rectangle's start on the other axis.
    let cross = fc - mc - c0;
    let (x, y, w, h, ox, oy) = if vertical {
        (c0, start, clen, end - start, cross, main)
    } else {
        (start, c0, end - start, clen, main, cross)
    };
    (
        gdk::Rectangle::new(
            x.round() as i32,
            y.round() as i32,
            w.round().max(1.0) as i32,
            h.round().max(1.0) as i32,
        ),
        (ox.round() as i32, oy.round() as i32),
        rest.round() != 0.0,
    )
}

/// `frame`, placed on `placement` of `anchor`, moved to the other side at
/// the same gap, and that side.
fn mirror(
    anchor: Bounds<Points>,
    placement: Placement,
    frame: Bounds<Points>,
) -> (Placement, Bounds<Points>) {
    let mut f = frame;
    let (ax, ay) = (anchor.origin.x.0, anchor.origin.y.0);
    let (aw, ah) = (anchor.size.width.0, anchor.size.height.0);
    let (fw, fh) = (frame.size.width.0, frame.size.height.0);
    let (fx, fy) = (frame.origin.x.0, frame.origin.y.0);
    let side = match placement {
        Placement::Bottom => {
            f.origin.y = px(ay - (fy - (ay + ah)) - fh);
            Placement::Top
        }
        Placement::Top => {
            f.origin.y = px(ay + ah + (ay - (fy + fh)));
            Placement::Bottom
        }
        Placement::Right => {
            f.origin.x = px(ax - (fx - (ax + aw)) - fw);
            Placement::Left
        }
        Placement::Left => {
            f.origin.x = px(ax + aw + (ax - (fx + fw)));
            Placement::Right
        }
    };
    (side, f)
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
    // The same on both axes: the popover's shadow (`shadow_class`) is.
    let m = (x.max(y) + MOTION_ROOM).ceil();
    (m, m)
}

/// Tells GTK, and through it the compositor, that the room `m` round a
/// popup's frame is shadow: GTK takes a popover's shadow from its contents'
/// `box-shadow` (its window geometry on Wayland, the rectangle an X11 popup
/// is kept on screen by), and the room the painter draws the overlay's own
/// shadow in is not one. Without it the compositor placed the whole
/// surface: a menu whose shadow reached past the screen's edge slid in by
/// it, its frame away from its trigger's start (Noop's account menu, at the
/// left of the screen, went 44 points right of its trigger).
///
/// The contents take a see-through shadow `m` wide (GTK puts them, and the
/// painter in them, `m` in from the surface's edges) and do not clip, so the
/// painter draws the overlay's shadow in that room.
fn shadow_class(popover: &gtk::Popover, m: i32) {
    for class in popover.css_classes() {
        if class.starts_with("nsh-popup-shadow-") {
            popover.remove_css_class(&class);
        }
    }
    let class = format!("nsh-popup-shadow-{m}");
    let new = SHADOWS.with_borrow_mut(|s| {
        let new = !s.contains(&m);
        if new {
            s.push(m);
        }
        new
    });
    if new {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(&format!(
            "popover.{class} > contents {{ box-shadow: 0 0 0 {m}px transparent; }}"
        ));
        gtk::style_context_add_provider_for_display(
            &popover.display(),
            &provider,
            POPUP_PRIORITY + 1,
        );
    }
    popover.add_css_class(&class);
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
    // The painter is the frame, the shadow's width in from the surface's
    // start.
    let x = gdk_popup.position_x() as f32 + px_ as f32 + painter_at.x() - nx as f32 - root_at.x();
    let y = gdk_popup.position_y() as f32 + py_ as f32 + painter_at.y() - ny as f32 - root_at.y();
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
    // overlay's room there. The compositor cuts the frame (the shadow is
    // not its to cut) and GTK keeps the shadow on both sides, so the frame
    // is what the surface has past the painter's start, less the shadow on
    // the far side.
    // Flipped with part of the gap in the offset: the gap is wrong on this
    // side, so it is asked for this side instead.
    if placement != popup.asked.get() && popup.rest.get() && popup.flipped.get().is_none() {
        popup.flipped.set(Some(placement));
        popup.request.set(None);
        place(popup);
        return;
    }
    let frame = view.state().frame;
    let (mx, my) = popup.margin.get();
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
        (px_ as f32 + painter_at.x()).round() as i32,
        (py_ as f32 + painter_at.y()).round() as i32,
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

/// The length of an overlay's frame (`frame` long, starting at the
/// painter's start `painter_at`, `margin` of shadow past its end) a popup
/// surface `surface` long shows.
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
    crate::window::drop_token_on_press(&popup.popover);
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

/// Whether `event` happened on the popup of one of `root`'s overlays (not
/// on its window, nor on another popover such as a hosted widget's list).
pub(crate) fn on_popup_of(root: &NshView, event: &gdk::Event) -> bool {
    let Some(target) = event.surface() else {
        return false;
    };
    OPEN.with_borrow(|o| {
        o.iter().any(|p| {
            p.popover.surface().as_ref() == Some(&target) && p.root.upgrade().as_ref() == Some(root)
        })
    })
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
    let far = point(px(-1.0e6), px(-1.0e6));
    for (id, _) in open_roots(surface, window) {
        surface.control(|c| c.press_beyond_root_of(id, far));
    }
}

/// The root view in `window` of each open popup of `surface`, with its node.
fn open_roots(surface: &Surface, window: &gtk::Window) -> Vec<(NodeId, NshView)> {
    OPEN.with_borrow(|o| {
        o.iter()
            .filter(|p| p.surface == surface.key())
            .filter_map(|p| Some((p.root_id, p.root.upgrade()?)))
            .filter(|(_, root)| {
                root.root().is_some_and(|r| {
                    r.upcast_ref::<gtk::Widget>() == window.upcast_ref::<gtk::Widget>()
                })
            })
            .collect()
    })
}

/// Watches the toplevel of `root` while popups are open: losing the focus is
/// a press beyond its root views, and getting it back shows the popups the
/// compositor took down as it left.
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
        let Some(surface) = weak.upgrade() else {
            return;
        };
        if !window.is_active() {
            press_beyond(&surface, window);
            return;
        }
        // Once the focus events that came with this one are through: a late
        // one may tell of a window hidden again since, whose popup the
        // compositor may not place (sway, in its scratchpad), with GTK
        // waiting for it. GTK hides a popup taken down from an idle too.
        let window = window.downgrade();
        glib::idle_add_local_once(move || {
            let Some(window) = window.upgrade().filter(|w| w.is_active()) else {
                return;
            };
            for (_, root) in open_roots(&surface, &window) {
                // Else as the window draws its first frame ([`watch`]).
                if surface.popups.drawn(&root) {
                    show_popups(&root);
                }
            }
        });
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
    gtk::style_context_add_provider_for_display(&root.display(), &provider, POPUP_PRIORITY);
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
    use nsh_core::MountItem;

    use super::*;
    use crate::gtk_test::{self, wait_until};

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Points> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    /// A window showing a view whose overlay popup is open.
    fn with_popup() -> (Rc<Surface>, gtk::Window, gtk::Popover) {
        let mut props = Box::<nsh_core::ViewProps>::default();
        props.overlay_anchor = Some(nsh_core::overlay::PlacedAnchor {
            bounds: gtk_test::frame(20.0, 0.0, 80.0, 20.0),
            node: None,
            placement: Placement::Bottom,
        });
        let surface = gtk_test::surface();
        gtk_test::apply(
            &surface,
            &[
                MountItem::Create {
                    id: 2,
                    kind: nsh_core::ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::Frame {
                    id: 2,
                    frame: gtk_test::frame(20.0, 20.0, 80.0, 40.0),
                },
                MountItem::ViewProps { id: 2, props },
            ],
        );
        let window = gtk_test::show(&surface);
        open(
            &surface,
            ROOT_ID,
            &surface.root,
            &gtk_test::view(&surface, 2),
        );
        let popup = popups_of(&surface.root).pop().expect("the popup");
        (surface, window, popup.popover.clone())
    }

    /// GTK maps a popover in its window's own map, waiting there for the
    /// compositor to place it: a popup must not be visible until the window
    /// drew.
    #[test]
    fn a_popup_shows_only_after_its_window_drew() {
        gtk_test::run(|| {
            let (surface, window, popover) = with_popup();
            let hide_and_show = {
                let window = window.clone();
                move || {
                    window.set_visible(false);
                    window.set_visible(true);
                }
            };
            // Opened before the window's first frame.
            assert!(!popover.get_visible());
            assert!(wait_until(|| popover.is_mapped()));
            // Hidden and shown again in one turn of the main loop.
            hide_and_show();
            assert!(!popover.get_visible());
            assert!(wait_until(|| popover.is_mapped()));
            // The same during a frame, whose end is not the window's first.
            let clock = window.frame_clock().expect("a shown window's clock");
            let seen = Rc::new(Cell::new(None));
            let handlers = Rc::new(RefCell::new(Vec::new()));
            handlers.borrow_mut().push(clock.connect_before_paint({
                let (seen, handlers, popover) = (seen.clone(), handlers.clone(), popover.clone());
                let once = Cell::new(true);
                move |clock| {
                    if !once.take() {
                        return;
                    }
                    hide_and_show();
                    let (seen, popover) = (seen.clone(), popover.clone());
                    handlers
                        .borrow_mut()
                        .push(clock.connect_after_paint(move |_| {
                            if seen.get().is_none() {
                                seen.set(Some(popover.get_visible()));
                            }
                        }));
                }
            }));
            window.queue_draw();
            assert!(wait_until(|| seen.get().is_some()));
            assert_eq!(seen.get(), Some(false));
            assert!(wait_until(|| popover.is_mapped()));
            for handler in handlers.take() {
                clock.disconnect(handler);
            }
            // Closed while its window is hidden, it stays so.
            window.set_visible(false);
            close(&surface, &popups_of(&surface.root)[0]);
            window.set_visible(true);
            assert!(wait_until(|| surface.popups.drawn(&surface.root)));
            assert!(!popover.get_visible());
            window.destroy();
        });
    }

    /// sway takes a window's popups down as another window or workspace gets
    /// the focus, which X11 does not: the test hides the popover as GTK does
    /// when it hears so.
    #[cfg(feature = "dev")]
    #[test]
    fn a_popup_the_compositor_took_down_returns_with_the_focus() {
        gtk_test::run(|| {
            let (surface, window, popover) = with_popup();
            open(
                &surface,
                ROOT_ID,
                &surface.root,
                &gtk_test::view(&surface, 2),
            );
            let closed = popups_of(&surface.root)[1].popover.clone();
            assert!(wait_until(|| popover.is_mapped() && closed.is_mapped()));
            let other = gtk::Window::new();
            other.present();
            assert!(wait_until(|| other.is_mapped()));
            crate::xtest::Xtest::with(|x| {
                x.focus(&window);
                assert!(wait_until(|| window.is_active()));
                x.focus(&other);
                assert!(wait_until(|| !window.is_active()));
                popover.set_visible(false);
                closed.set_visible(false);
                // Its overlay closes meanwhile.
                close(&surface, &popups_of(&surface.root)[1]);
                x.focus(&window);
                assert!(wait_until(|| popover.is_mapped()));
                assert!(!closed.get_visible());
            })
            .expect("real XTest is required");
            other.destroy();
            window.destroy();
        });
    }

    #[test]
    fn a_menu_closes_with_its_window() {
        gtk_test::run(|| {
            let surface = gtk_test::surface();
            let window = gtk_test::show(&surface);
            let menu = gtk::Popover::new();
            menu.set_child(Some(&gtk::Label::new(Some("Copy"))));
            menu.set_parent(&surface.root);
            let closed = Rc::new(Cell::new(0));
            menu.connect_closed({
                let closed = closed.clone();
                move |_| closed.set(closed.get() + 1)
            });
            // Opened with its window, it waits for the first frame.
            popup_menu(&surface, &menu);
            assert!(!menu.get_visible());
            assert!(wait_until(|| menu.is_mapped()));
            window.set_visible(false);
            assert_eq!((menu.get_visible(), closed.get()), (false, 1));
            // Opened in a hidden window, it closes at once.
            popup_menu(&surface, &menu);
            assert_eq!((menu.get_visible(), closed.get()), (false, 2));
            // Closed before the first frame, it does not show with it.
            window.set_visible(true);
            popup_menu(&surface, &menu);
            close_menu(&surface, &menu);
            assert!(wait_until(|| surface.popups.drawn(&surface.root)));
            assert_eq!((menu.get_visible(), closed.get()), (false, 3));
            window.set_visible(false);
            // Its window hides before the first frame.
            window.set_visible(true);
            popup_menu(&surface, &menu);
            window.set_visible(false);
            assert_eq!((menu.get_visible(), closed.get()), (false, 4));
            menu.unparent();
            window.destroy();
        });
    }

    #[test]
    fn a_whole_frame_keeps_its_room() {
        // A 44-point menu with 66 points of shadow on each side, the
        // painter 66 in: the surface is the frame and both shadows.
        assert_eq!(room(176.0, 66.0, 66.0, 44.0), 44.0);
    }

    #[test]
    fn a_frame_the_compositor_cut_takes_what_is_left() {
        // 300 points of menu the compositor cut to 200 of frame: GTK keeps
        // the 66 of shadow on both sides of it.
        assert_eq!(room(332.0, 66.0, 66.0, 300.0), 200.0);
    }

    #[test]
    fn a_popup_goes_where_the_core_placed_its_overlay_and_keeps_its_gap_flipped() {
        // A trigger at (100, 50) 80 × 30; the menu 8 below it, 120 × 60,
        // with 20 of room around it.
        let anchor = rect(100.0, 50.0, 80.0, 30.0);
        let frame = rect(100.0, 88.0, 120.0, 60.0);
        let (r, o, rest) = layout(anchor, Placement::Bottom, frame, (20.0, 20.0));
        // The rectangle is the trigger less 12 (20 of margin, 8 of gap) at
        // both ends: the popup's top (68) is its bottom, and flipped the
        // popup's bottom is its top (62), the menu's 8 above the trigger.
        assert_eq!((r.x(), r.y(), r.width(), r.height()), (100, 62, 80, 6));
        assert_eq!((o, rest), ((-20, 0), false));
        // Asked above: the same rectangle.
        let frame = rect(100.0, -18.0, 120.0, 60.0);
        let (r, o, _) = layout(anchor, Placement::Top, frame, (20.0, 20.0));
        assert_eq!((r.y(), r.y() + r.height()), (62, 68));
        assert_eq!(o, (-20, 0));
        // Beside, at the trigger's top.
        let frame = rect(184.0, 50.0, 120.0, 60.0);
        let (r, o, _) = layout(anchor, Placement::Right, frame, (10.0, 10.0));
        assert_eq!((r.x(), r.x() + r.width()), (106, 174));
        assert_eq!(o, (0, -10));
    }

    #[test]
    fn a_popup_starts_at_its_frame_not_its_shadow() {
        // Noop's account menu: a trigger at the window's left, 10 in, the
        // menu above it at its start with 57 of shadow room. The room is
        // the popup's shadow to the compositor, so the rectangle and offset
        // are the frame's own: the popover starts on the trigger's start,
        // not 57 left of it, where a compositor slid it back on screen and
        // the menu went right of its trigger.
        let anchor = rect(10.0, 754.0, 268.0, 36.0);
        for (align_x, width) in [(10.0, 266.0), (12.0, 264.0), (-30.0, 340.0)] {
            let frame = rect(align_x, 520.0, width, 228.0);
            let (r, o, rest) = frame_rect(anchor, Placement::Top, frame);
            assert!(!rest);
            assert_eq!(r.x() + o.0, align_x as i32);
            assert_eq!(r.y() - o.1, 748);
        }
    }

    #[test]
    fn a_flipped_menu_keeps_its_gap_from_the_trigger() {
        // A 36-point trigger at the window's bottom, the menu 6 below it
        // with 20 of room around it. The compositor puts a flipped popup's
        // bottom at the rectangle's top: the menu's bottom must be 6 above
        // the trigger, not the margin above it.
        let anchor = rect(8.0, 800.0, 200.0, 36.0);
        let frame = rect(8.0, 842.0, 220.0, 180.0);
        let m = 20.0;
        let (r, o, rest) = layout(anchor, Placement::Bottom, frame, (m, m));
        assert!(!rest);
        assert_eq!((r.y() + r.height() + o.1) as f32 + m, 842.0);
        assert_eq!((r.y() + o.1) as f32 - m, 794.0);
    }

    #[test]
    fn a_short_trigger_puts_the_rest_in_the_offset_and_asks_the_other_side() {
        // Noop's account menu: a 36-point trigger, 6 of gap, 37 of shadow
        // room. The rectangle keeps a point, the rest goes in the offset
        // (right below), and the flipped side is asked for itself.
        let anchor = rect(8.0, 800.0, 200.0, 36.0);
        let frame = rect(8.0, 842.0, 220.0, 180.0);
        let m = 37.0;
        let (r, o, rest) = layout(anchor, Placement::Bottom, frame, (m, m));
        assert!(rest);
        assert_eq!((r.y() + r.height() + o.1) as f32 + m, 842.0);
        let (side, f) = mirror(anchor, Placement::Bottom, frame);
        assert_eq!(side, Placement::Top);
        assert_eq!(f.origin.y.0 + f.size.height.0, 794.0);
        let (r, o, _) = layout(anchor, side, f, (m, m));
        assert_eq!((r.y() + o.1) as f32 - m, 794.0);
        // And back.
        let (side, f) = mirror(anchor, side, f);
        assert_eq!((side, f.origin.y.0), (Placement::Bottom, 842.0));
    }
}
