//! Anchored overlays shown past the edges of their window
//! ([`nsh_core::ViewProps::beyond_root`]): each
//! in a borderless panel of its own, a child window of the window it
//! belongs to, as the system's menus show over the screen.
//!
//! The core places these overlays in the part of the window's screen that
//! nothing of the system's covers at the window's level ([`overlay_area`]),
//! in its root view's coordinates ([`sync`] gives it as each batch ends and
//! as the window moves, [`window_moved`]). The overlay's `NSView`
//! moves into the panel's [`PopupHost`], whose bounds start at the panel's
//! place in the root view's coordinates, so the overlay's frame (the
//! core's, relative to the root view) stays as it is; its logical parent
//! stays the root view, which picking, the keyboard focus and the views'
//! visibility follow ([`adopted`]). Core Animation draws it there with its
//! own `boxShadow` on a clear, shadowless panel, which a child window moves
//! with its parent.
//!
//! AppKit takes no first responder from another window, so a view of the
//! overlay that takes the keyboard focus is its panel's first responder,
//! and the panel the key window while the keyboard is in the window's
//! group, as a popover's window is; the window stays the main window and
//! looks active (the panel shares its parent's key state,
//! `_sharesParentKeyState`, as a popover's window does).
//! [`make_first_responder`] moves the focus within a window and its panels,
//! [`focus_window`] tells which of them holds it. The host hands the
//! pointer's events to the window's root view, which picks among its
//! overlays first ([`overlays_of`]) at the same point ([`event_point`]).
//! The panel lets the pointer through where it shows only the overlay's
//! shadow (`ignoresMouseEvents`, as the pointer moves), and a press
//! elsewhere than the window's root view or its panels (its title bar,
//! another window, another app) is a press beyond the root view, which
//! closes the menus that watch presses.
//!
//! Ordering a panel out holds the main thread for about a frame, so a
//! click-through overlay (a tooltip) leaves its panel in place, empty, for
//! a moment ([`Spare`]), and the next one of the same window shows in it: a
//! pointer moving along a toolbar makes and orders out no window for each
//! button's tooltip.

use std::{
    cell::{Cell, RefCell},
    ptr::NonNull,
    rc::Rc,
};

use block2::RcBlock;
use nsh_core::{Bounds, NodeId, PointerEvents, Points, geometry::point};
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class,
    msg_send,
    rc::Retained,
    runtime::{AnyObject, Sel},
    sel,
};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSBackingStoreType, NSColor, NSEvent, NSEventMask,
    NSPanel, NSResponder, NSScreen, NSTextView, NSTrackingArea, NSTrackingAreaOptions, NSView,
    NSWindow, NSWindowCollectionBehavior, NSWindowLevel, NSWindowOrderingMode, NSWindowSharingType,
    NSWindowStyleMask,
};
use objc2_core_graphics::{kCGDockWindowLevel, kCGMainMenuWindowLevel};
use objc2_foundation::{NSEdgeInsets, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize};

use crate::{surface::Surface, view::NshView};

/// Room around the overlay's frame for what its children draw past it
/// in motion (a row scaled as it shows), beyond its own shadows.
const MOTION_ROOM: f64 = 12.0;

thread_local! {
    /// Every open popup of this thread.
    static OPEN: RefCell<Vec<Rc<Popup>>> = const { RefCell::new(Vec::new()) };
    /// The event monitors following the pointer (click-through of the
    /// shadows) while popups that take it show.
    static POINTER_MONITORS: RefCell<Vec<Retained<AnyObject>>> = const { RefCell::new(Vec::new()) };
    /// The monitors following the presses (beyond the root views) while
    /// popups show.
    static PRESS_MONITORS: RefCell<Vec<Retained<AnyObject>>> = const { RefCell::new(Vec::new()) };
    /// The empty panels waiting for the next click-through overlay.
    static SPARES: RefCell<Vec<Spare>> = const { RefCell::new(Vec::new()) };
    /// The last [`Spare::id`] given.
    static LAST_SPARE: Cell<u64> = const { Cell::new(0) };
    /// See [`refocusing`].
    static REFOCUSING: Cell<bool> = const { Cell::new(false) };
}

/// A surface's overlays shown beyond their windows.
#[derive(Default)]
pub(crate) struct Popups {
    /// The area each root view was last given (`None`: its overlays stay
    /// in it), so only changes are sent.
    areas: RefCell<Vec<(NodeId, Option<Bounds<Points>>)>>,
}

/// An overlay shown in a panel of its own.
struct Popup {
    surface: u64,
    view: NshView,
    /// The root view it is in and that root's node.
    root: NshView,
    root_id: NodeId,
    /// The window it belongs to, whose child window the panel is.
    owner: Retained<NSWindow>,
    panel: Retained<NSPanel>,
    host: Retained<PopupHost>,
    /// Whether its panel holds its window's keyboard focus
    /// ([`make_first_responder`]).
    focused: Cell<bool>,
}

/// How long a [`Spare`] waits for the next overlay, in milliseconds: past
/// the 300 ms in which the core shows the next tooltip at once.
const SPARE_MS: u64 = 400;

/// The panel of a click-through overlay that closed, still ordered in but
/// empty, letting the pointer through: the next such overlay of its root
/// view shows in it ([`take_spare`]), or it goes after [`SPARE_MS`].
struct Spare {
    id: u64,
    surface: u64,
    root: NshView,
    owner: Retained<NSWindow>,
    panel: Retained<NSPanel>,
    host: Retained<PopupHost>,
}

/// Whether `view` lets the pointer through whatever its state
/// (`pointerEvents: none`), so its panel never takes it.
fn click_through(view: &NshView) -> bool {
    matches!(view.state().props().pointer_events, PointerEvents::None)
}

/// After each batch (and as a window moves or resizes): each root view is
/// given the visible area of its window's screen, the overlays marked shown
/// beyond their root view get a panel and those no longer marked lose it.
pub(crate) fn sync(surface: &Surface) {
    if surface.terminal.get() {
        return;
    }
    let mut roots = vec![surface.root.clone()];
    roots.extend(crate::window::roots(surface));
    tell_areas(surface, &roots);
    let shown: Vec<Rc<Popup>> = OPEN.with_borrow(|o| {
        o.iter()
            .filter(|p| p.surface == surface.key())
            .cloned()
            .collect()
    });
    let mut adoption_changed = false;
    for popup in shown {
        let keep = popup.view.parent_view().as_ref() == Some(&popup.root)
            && popup.root.ns().window().as_deref() == Some(&*popup.owner)
            && shows_beyond(&popup.view);
        if keep {
            place(&popup);
            if NSEvent::pressedMouseButtons() == 0 {
                sync_pointer(&popup, NSEvent::mouseLocation());
            }
        } else {
            close(&popup, true);
            adoption_changed = true;
        }
    }
    for root in roots {
        let Some(owner) = root.ns().window() else {
            continue;
        };
        for view in root.child_views() {
            if !shows_beyond(&view) {
                continue;
            }
            let known = OPEN.with_borrow(|o| o.iter().any(|p| p.view == view));
            if !known {
                open(surface, &root, &owner, &view);
                adoption_changed = true;
            }
        }
    }
    if adoption_changed && let Ok(anim) = surface.anim.try_borrow() {
        anim.invalidate_visibility();
    }
    follow_while_open();
}

/// A window of `surface` moved, resized or went to another screen: its
/// overlays' area follows, and their panels their place.
pub(crate) fn window_moved(surface: &Surface) {
    if OPEN.with_borrow(Vec::is_empty) && surface.popups.areas.borrow().is_empty() {
        return;
    }
    sync(surface);
}

/// Whether `view` is an overlay the core placed for a panel of its own.
fn shows_beyond(view: &NshView) -> bool {
    let s = view.state();
    s.props().beyond_root && s.props().overlay_anchor.is_some() && !s.style().hidden
}

/// Gives each root view the area of its window's screen its overlays show
/// in ([`work_area`]), in its coordinates (none while it has no screen).
fn tell_areas(surface: &Surface, roots: &[NshView]) {
    let mut areas = surface.popups.areas.borrow_mut();
    let ids: Vec<NodeId> = roots.iter().map(NshView::id).collect();
    areas.retain(|(id, _)| ids.contains(id));
    for root in roots {
        let id = root.id();
        let area = work_area(root);
        let at = areas.iter().position(|(r, _)| *r == id);
        match at {
            Some(i) if areas[i].1 == area => continue,
            None if area.is_none() => continue,
            Some(i) => areas[i].1 = area,
            None => areas.push((id, area)),
        }
        surface.control(|c| c.set_root_overlay_area(id, area));
    }
}

/// The area of the screen `root`'s window is on that its overlays show in
/// at the window's level ([`overlay_area`]), in `root`'s coordinates.
fn work_area(root: &NshView) -> Option<Bounds<Points>> {
    let window = root.ns().window()?;
    let screen = window.screen()?;
    let area = overlay_area(
        screen.frame(),
        screen.visibleFrame(),
        screen.safeAreaInsets(),
        nsh_platform_apple::headless::shown_level(window.level()),
    );
    let in_window = window.convertRectFromScreen(area);
    let r = root.ns().convertRect_fromView(in_window, None);
    Some(Bounds::new(
        point(Points(r.origin.x as f32), Points(r.origin.y as f32)),
        nsh_core::Size::new(Points(r.size.width as f32), Points(r.size.height as f32)),
    ))
}

/// The part of a screen of `frame` that a window at `level` shows its
/// overlays in, in screen coordinates. The menu bar and the Dock, which the
/// screen's `visible` frame leaves out (the menu bar at its top, the Dock
/// at its bottom, left or right), are drawn over the windows up to their
/// levels, so those windows' overlays stay clear of them. A window above
/// the Dock (`aboveDock`, `screenSaver`, or a level its app gave it) is
/// drawn over it, as an overlay of the window is: there its overlays reach
/// the screen's edge, so a tooltip of a button over the Dock stays next to
/// the button. Above the menu bar too, they reach the screen's top, less
/// what the camera housing takes (`safe`, the screen's safe area).
pub(crate) fn overlay_area(
    frame: NSRect,
    visible: NSRect,
    safe: NSEdgeInsets,
    level: NSWindowLevel,
) -> NSRect {
    let edges = |r: NSRect| {
        let (x, y) = (r.origin.x, r.origin.y);
        (x, y, x + r.size.width, y + r.size.height)
    };
    let (mut left, mut bottom, mut right, mut top) = edges(visible);
    let (frame_left, frame_bottom, frame_right, frame_top) = edges(frame);
    if level > kCGDockWindowLevel as NSWindowLevel {
        left = frame_left + safe.left;
        bottom = frame_bottom + safe.bottom;
        right = frame_right - safe.right;
    }
    if level > kCGMainMenuWindowLevel as NSWindowLevel {
        top = frame_top - safe.top;
    }
    NSRect::new(
        NSPoint::new(left, bottom),
        NSSize::new((right - left).max(0.0), (top - bottom).max(0.0)),
    )
}

/// A new panel for an overlay of `root`, and the host in it.
fn make_panel(surface: &Surface, root: &NshView) -> (Retained<NSPanel>, Retained<PopupHost>) {
    let mtm = surface.mtm;
    let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
    let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
    // SAFETY: NSWindow's designated initializer.
    let panel: Retained<PopupPanel> = unsafe {
        msg_send![
            PopupPanel::alloc(mtm),
            initWithContentRect: rect,
            styleMask: style,
            backing: NSBackingStoreType::Buffered,
            defer: false
        ]
    };
    // SAFETY: the panel is kept in `OPEN` or `SPARES` until it closes.
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    // The overlay draws its own shadow (`boxShadow`), as on every other
    // platform; the window's would outline the whole clear panel.
    panel.setHasShadow(false);
    panel.setHidesOnDeactivate(false);
    panel.setFloatingPanel(false);
    panel.setBecomesKeyOnlyIfNeeded(true);
    panel.setAcceptsMouseMovedEvents(true);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::Transient
            | NSWindowCollectionBehavior::IgnoresCycle
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    let host = PopupHost::new(mtm, surface.key(), root.id());
    panel.setContentView(Some(&host));
    (Retained::into_super(panel), host)
}

/// Takes the panel a click-through overlay of `root` left, for the next one.
/// Only the topmost of `owner`'s child windows: one that opened since stays
/// below the overlay.
fn take_spare(
    root: &NshView,
    owner: &NSWindow,
) -> Option<(Retained<NSPanel>, Retained<PopupHost>)> {
    let top = owner.childWindows()?.lastObject()?;
    SPARES.with_borrow_mut(|spares| {
        let at = spares
            .iter()
            .position(|s| &s.root == root && &*s.owner == owner && is_panel(&s.panel, &top))?;
        let spare = spares.remove(at);
        Some((spare.panel, spare.host))
    })
}

fn open(surface: &Surface, root: &NshView, owner: &NSWindow, view: &NshView) {
    let spare = click_through(view)
        .then(|| take_spare(root, owner))
        .flatten();
    let shown = spare.is_some();
    let (panel, host) = spare.unwrap_or_else(|| make_panel(surface, root));
    // Match the root view's explicit appearance (`setColorScheme`, `nsh.json`),
    // falling back to the owner window's when the surface follows the system,
    // so an embedded `AppView`'s popups do not pick up its host app's appearance.
    panel.setAppearance(panel_appearance(root, owner).as_deref());
    let popup = Rc::new(Popup {
        surface: surface.key(),
        view: view.clone(),
        root: root.clone(),
        root_id: root.id(),
        owner: Retained::from(owner),
        panel,
        host,
        focused: Cell::new(false),
    });
    // A view of the overlay that has the focus already (focused as it
    // opened) keeps it in the panel, which reports no focus again; a text
    // view editing there keeps its selection.
    let focused = focus_window(owner).firstResponder().and_then(|r| {
        r.downcast::<NSView>()
            .ok()
            .filter(|v| v.isDescendantOf(view.ns()))
    });
    let selection = focused
        .as_deref()
        .and_then(|v| v.downcast_ref::<NSTextView>())
        .map(|t| t.selectedRange());
    // The field a field editor edits, which the panel edits again with its
    // own; any other view itself.
    let keeps = focused.as_ref().map(|v| {
        v.downcast_ref::<NSTextView>()
            .and_then(|t| t.delegate())
            .and_then(|field| field.downcast::<NSView>().ok())
            .unwrap_or_else(|| v.clone())
    });
    OPEN.with_borrow_mut(|o| o.push(popup.clone()));
    REFOCUSING.set(focused.is_some());
    place(&popup);
    // AppKit focuses the panel's first key view as it is ordered in unless
    // it is told which view to focus: the one that keeps the focus, else the
    // host, which takes none, so an overlay opening focuses nothing.
    popup
        .panel
        .setInitialFirstResponder(Some(keeps.as_deref().unwrap_or(&popup.host)));
    sync_pointer(&popup, NSEvent::mouseLocation());
    // AppKit does not leave a child window out of screen captures with its
    // parent. A spare panel may be behind too: a host changes its window's
    // sharing type without telling.
    let sharing = crate::window::overlay_sharing_type(surface, popup.root_id, owner);
    if popup.panel.sharingType() != sharing {
        popup.panel.setSharingType(sharing);
    }
    // A spare panel is ordered in already.
    if !shown {
        // A child window stays above its parent and moves with it.
        // SAFETY: both windows are AppKit's, alive while this runs.
        unsafe {
            owner.addChildWindow_ordered(&popup.panel, NSWindowOrderingMode::Above);
        }
        popup.panel.orderFront(None);
    }
    if let Some(responder) = focused {
        // A field moved to another window begins editing again there, with
        // that window's field editor and its whole text selected, and the
        // field editor it had is left in no window: the focus goes to the
        // one the panel edits with now.
        let responder = popup
            .panel
            .firstResponder()
            .and_then(|r| r.downcast::<NSView>().ok())
            .filter(|v| v.isDescendantOf(view.ns()))
            .unwrap_or(responder);
        make_first_responder(owner, Some(&responder));
        if let (Some(range), Some(text)) = (selection, responder.downcast_ref::<NSTextView>()) {
            text.setSelectedRange(range);
        }
    }
    REFOCUSING.set(false);
    crate::sight::moved();
}

/// Whether AppKit is transferring an overlay's first responder into its
/// panel. The logical keyboard focus stays on that view during the move.
pub(crate) fn refocusing() -> bool {
    REFOCUSING.get()
}

/// The appearance a popup panel takes: its root view's explicit one when
/// forced, else its owner window's.
fn panel_appearance(root: &NshView, owner: &NSWindow) -> Option<Retained<NSAppearance>> {
    root.ns().appearance().or_else(|| owner.appearance())
}

/// The app's appearance changed (`setColorScheme`, or the host window's
/// effective appearance under `"system"`): open popups of `surface` follow,
/// falling back to their owner window's appearance when cleared.
pub(crate) fn set_appearance(surface: &Surface, appearance: Option<&NSAppearance>) {
    let key = surface.key();
    OPEN.with_borrow(|open| {
        for popup in open.iter().filter(|p| p.surface == key) {
            let fallback;
            let target = match appearance {
                Some(appearance) => Some(appearance),
                None => {
                    fallback = popup.owner.appearance();
                    fallback.as_deref()
                }
            };
            popup.panel.setAppearance(target);
        }
    });
}

/// The app took the window `owner` out of screen captures or put it back
/// (`capture`): the panels of its overlays follow, those waiting for the
/// next one too.
pub(crate) fn set_sharing_type(owner: &NSWindow, sharing: NSWindowSharingType) {
    OPEN.with_borrow(|open| {
        for popup in open.iter().filter(|p| &*p.owner == owner) {
            popup.panel.setSharingType(sharing);
        }
    });
    SPARES.with_borrow(|spares| {
        for spare in spares.iter().filter(|s| &*s.owner == owner) {
            spare.panel.setSharingType(sharing);
        }
    });
}

/// Closes `popup`, whose panel may wait for the next one
/// (`spare`, [`keep_spare`]).
fn close(popup: &Rc<Popup>, spare: bool) {
    let focused = popup.focused.get();
    // The keyboard focus in it goes back to its window's root view, and
    // the keyboard to the window.
    if focused {
        make_first_responder(&popup.owner, Some(popup.root.ns()));
    }
    OPEN.with_borrow_mut(|o| o.retain(|p| !Rc::ptr_eq(p, popup)));
    // Back in its root view while it stays (the mark gone, overlays kept
    // in the window), or out of every view (hidden).
    if holds(&popup.host, &popup.view) {
        popup.view.ns().removeFromSuperview();
        if popup.view.parent_view().as_ref() == Some(&popup.root) {
            popup.view.insert_before(&popup.root, None);
        }
    }
    if !(spare && !focused && keep_spare(popup)) {
        order_out(&popup.owner, &popup.panel);
    }
    crate::sight::moved();
}

fn order_out(owner: &NSWindow, panel: &NSPanel) {
    owner.removeChildWindow(panel);
    panel.orderOut(None);
}

/// Leaves the panel of `popup`, a click-through overlay that closed, in
/// place and empty for the next one; whether it did.
fn keep_spare(popup: &Popup) -> bool {
    if !click_through(&popup.view)
        || !popup.panel.ignoresMouseEvents()
        || !popup.host.subviews().is_empty()
        || popup.root.ns().window().as_deref() != Some(&*popup.owner)
    {
        return false;
    }
    let id = LAST_SPARE.get() + 1;
    LAST_SPARE.set(id);
    SPARES.with_borrow_mut(|spares| {
        spares.push(Spare {
            id,
            surface: popup.surface,
            root: popup.root.clone(),
            owner: popup.owner.clone(),
            panel: popup.panel.clone(),
            host: popup.host.clone(),
        })
    });
    crate::surface::after(SPARE_MS, move || drop_spares(|s| s.id == id));
    true
}

/// Orders out the spare panels `gone` picks.
fn drop_spares(gone: impl Fn(&Spare) -> bool) {
    // Out of the list first: AppKit may call back as a window goes.
    let gone: Vec<Spare> =
        SPARES.with_borrow_mut(|spares| spares.extract_if(.., |s| gone(s)).collect());
    for spare in gone {
        order_out(&spare.owner, &spare.panel);
    }
}

/// Moves `popup`'s panel over its overlay's frame and what it draws around
/// it, the overlay's view into it.
fn place(popup: &Popup) {
    let frame = popup.view.state().frame;
    let [left, top, right, bottom] = margin(&popup.view);
    let area = NSRect::new(
        NSPoint::new(
            frame.origin.x.0 as f64 - left,
            frame.origin.y.0 as f64 - top,
        ),
        NSSize::new(
            frame.size.width.0 as f64 + left + right,
            frame.size.height.0 as f64 + top + bottom,
        ),
    );
    let in_window = popup.root.ns().convertRect_toView(area, None);
    let on_screen = popup.owner.convertRectToScreen(in_window);
    if popup.panel.frame() != on_screen {
        popup.panel.setFrame_display(on_screen, true);
    }
    // The host's coordinates are the root view's over the panel: the
    // overlay keeps its frame.
    popup
        .host
        .setFrame(NSRect::new(NSPoint::new(0.0, 0.0), on_screen.size));
    popup.host.setBoundsOrigin(area.origin);
    if !holds(&popup.host, &popup.view) {
        popup.host.addSubview(popup.view.ns());
    }
}

/// Whether `view` is in `host`.
fn holds(host: &PopupHost, view: &NshView) -> bool {
    let host: &NSView = host;
    crate::view::superview(view.ns()).is_some_and(|s| std::ptr::eq::<NSView>(&*s, host))
}

/// Whether `window` is `panel`.
fn is_panel(panel: &NSPanel, window: &NSWindow) -> bool {
    let panel: &NSWindow = panel;
    std::ptr::eq(panel, window)
}

/// The room around overlay `view`'s frame its panel has on each side,
/// `[left, top, right, bottom]`: what it and its views draw past that side
/// (their shadows and outlines: a menu's card, inside the overlay, draws the
/// shadow), and room for motion.
fn margin(view: &NshView) -> [f64; 4] {
    let (w, h) = {
        let s = view.state();
        (s.frame.size.width.0, s.frame.size.height.0)
    };
    sides(drawn(view), w, h)
}

/// The room past each side of a `w` × `h` frame for what draws over
/// `drawn` (`[left, top, right, bottom]` in the frame's coordinates), and
/// for motion.
fn sides(drawn: [f32; 4], w: f32, h: f32) -> [f64; 4] {
    let [left, top, right, bottom] = drawn;
    [-left, -top, right - w, bottom - h].map(|past| (past.max(0.0) as f64 + MOTION_ROOM).ceil())
}

/// What `view` and its shown views draw, `[left, top, right, bottom]` in
/// its own coordinates: their frames, out by their shadows and outlines.
fn drawn(view: &NshView) -> [f32; 4] {
    let (mut area, clips) = {
        let s = view.state();
        let (w, h) = (s.frame.size.width.0, s.frame.size.height.0);
        let mut area = [0.0, 0.0, w, h];
        let outline = s.style().outline;
        if outline.is_visible() {
            let o = (outline.offset + outline.width).0.max(0.0);
            area = [
                area[0].min(-o),
                area[1].min(-o),
                area[2].max(w + o),
                area[3].max(h + o),
            ];
        }
        if let Some(e) = &s.style().effects {
            for b in e.box_shadows.iter().filter(|b| !b.inset && b.is_visible()) {
                let reach = b.spread.0 + 1.5 * b.blur.0.max(0.0);
                area = [
                    area[0].min(b.offset_x.0 - reach),
                    area[1].min(b.offset_y.0 - reach),
                    area[2].max(w + b.offset_x.0 + reach),
                    area[3].max(h + b.offset_y.0 + reach),
                ];
            }
        }
        (area, s.clips())
    };
    if clips {
        return area;
    }
    for child in view.child_views() {
        let origin = {
            let s = child.state();
            if s.style().hidden {
                continue;
            }
            s.frame.origin
        };
        let [l, t, r, b] = drawn(&child);
        let (x, y) = (origin.x.0, origin.y.0);
        area = [
            area[0].min(x + l),
            area[1].min(y + t),
            area[2].max(x + r),
            area[3].max(y + b),
        ];
    }
    area
}

/// Whether `view` was moved into a panel: its logical parent (the root
/// view) is not its superview, and it is the top of what shows there.
pub(crate) fn adopted(view: &NshView) -> bool {
    OPEN.with_borrow(|o| !o.is_empty() && o.iter().any(|p| &p.view == view))
}

/// Whether any panel is open on this thread.
pub(crate) fn any_open() -> bool {
    OPEN.with_borrow(|o| !o.is_empty())
}

/// The overlays of `root` shown in panels, bottom to top: picked before
/// the root's own views, which they are over.
pub(crate) fn overlays_of(root: &NshView) -> Vec<NshView> {
    OPEN.with_borrow(|o| {
        o.iter()
            .filter(|p| &p.root == root)
            .map(|p| p.view.clone())
            .collect()
    })
}

/// The host holding `overlay`, one of `root`'s overlays, in its panel: a
/// view raised directly above the overlay (a lifted input's pad) goes
/// there, in the root view's coordinates, not into the root view's window.
pub(crate) fn host_of(root: &NshView, overlay: &NSView) -> Option<Retained<NSView>> {
    OPEN.with_borrow(|o| {
        o.iter()
            .find(|p| {
                &p.root == root && std::ptr::eq(p.view.ns(), overlay) && holds(&p.host, &p.view)
            })
            .map(|p| Retained::into_super(p.host.clone()))
    })
}

/// Whether `view` is the host of the panel of one of `root`'s overlays.
pub(crate) fn is_host_of(root: &NshView, view: &NSView) -> bool {
    OPEN.with_borrow(|o| {
        o.iter()
            .any(|p| &p.root == root && std::ptr::eq::<NSView>(&**p.host, view))
    })
}

/// The overlay whose panel's host is `view`.
pub(crate) fn overlay_in(view: &NSView) -> Option<NshView> {
    OPEN.with_borrow(|o| {
        o.iter()
            .find(|p| std::ptr::eq::<NSView>(&**p.host, view))
            .map(|p| p.view.clone())
    })
}

/// The window an overlay's panel `window` belongs to, else `window`
/// itself: the window whose group of panels holds its keyboard focus.
pub(crate) fn key_window(window: Retained<NSWindow>) -> Retained<NSWindow> {
    OPEN.with_borrow(|o| {
        o.iter()
            .find(|p| is_panel(&p.panel, &window))
            .map(|p| p.owner.clone())
    })
    .unwrap_or(window)
}

/// The window whose first responder is `window`'s keyboard focus: the
/// panel of one of its overlays holding it, else `window` itself (a panel
/// is its own).
pub(crate) fn focus_window(window: &NSWindow) -> Retained<NSWindow> {
    OPEN.with_borrow(|o| {
        o.iter()
            .find(|p| p.focused.get() && &*p.owner == window)
            .map(|p| Retained::into_super(p.panel.clone()))
    })
    .unwrap_or_else(|| window.retain())
}

/// Whether the panel of one of the overlays of `window` (or of the window
/// `window`, a panel, belongs to) holds its keyboard focus.
pub(crate) fn focus_in_panel(window: &NSWindow) -> bool {
    let owner = key_window(window.retain());
    OPEN.with_borrow(|o| o.iter().any(|p| p.owner == owner && p.focused.get()))
}

/// Whether the panel of one of `window`'s overlays is the key window: the
/// window has the keyboard.
pub(crate) fn panel_is_key(window: &NSWindow) -> bool {
    OPEN.with_borrow(|o| {
        o.iter()
            .any(|p| &*p.owner == window && p.panel.isKeyWindow())
    })
}

/// Whether one of `window`'s overlay panels is key or is taking key focus via
/// [`make_first_responder`] (where AppKit resigns `window` before marking the
/// panel key).
pub(crate) fn panel_owns_key(window: &NSWindow) -> bool {
    OPEN.with_borrow(|o| {
        o.iter()
            .any(|p| &*p.owner == window && (p.panel.isKeyWindow() || p.focused.get()))
    })
}

/// The panel `panel` became the key window or stopped being it: its
/// window's state (`focused`) follows.
fn key_changed(panel: &NSWindow) {
    let found = OPEN.with_borrow(|o| {
        o.iter()
            .find(|p| is_panel(&p.panel, panel))
            .map(|p| (p.surface, p.root_id))
    });
    if let Some((key, root)) = found
        && let Some(surface) = Surface::with_key(key)
    {
        if !panel.isKeyWindow() {
            crate::input::cancel_press_on_blur(&surface, root);
        }
        let target = if root == nsh_core::ROOT_ID {
            crate::window_state::Target::Main
        } else {
            crate::window_state::Target::Own(root)
        };
        crate::window_state::report(&surface, target);
    }
}

/// `makeFirstResponder:` for `window` and the panels of its overlays: the
/// focus moves to the window `responder` is in (`window`'s own group;
/// without a view, the one holding it now), which becomes the key window
/// when the group has the keyboard. The window the focus leaves gives its
/// first responder up, so the view that had it hears its blur first.
/// Native components hear the move ([`crate::native::responder_changed`]).
pub(crate) fn make_first_responder(window: &NSWindow, responder: Option<&NSResponder>) -> bool {
    let moved = move_first_responder(window, responder);
    crate::native::responder_changed(window);
    moved
}

fn move_first_responder(window: &NSWindow, responder: Option<&NSResponder>) -> bool {
    if OPEN.with_borrow(Vec::is_empty) {
        return window.makeFirstResponder(responder);
    }
    let owner = key_window(window.retain());
    let target = responder
        .and_then(|r| r.downcast_ref::<NSView>())
        .and_then(NSView::window);
    let into = match target {
        Some(w) if *key_window(w.clone()) == *owner => w,
        Some(_) => return window.makeFirstResponder(responder),
        None => focus_window(&owner),
    };
    let group: Vec<Retained<NSWindow>> = OPEN.with_borrow(|o| {
        o.iter()
            .filter(|p| p.owner == owner)
            .map(|p| Retained::into_super(p.panel.clone()))
            .collect()
    });
    let has_key = owner.isKeyWindow() || group.iter().any(|w| w.isKeyWindow());
    let from = focus_window(&owner);
    if from != into {
        from.makeFirstResponder(None);
    }
    OPEN.with_borrow(|o| {
        for p in o.iter().filter(|p| p.owner == owner) {
            p.focused.set(is_panel(&p.panel, &into));
        }
    });
    if has_key && !into.isKeyWindow() {
        into.makeKeyWindow();
    }
    into.makeFirstResponder(responder)
}

/// The root view whose overlay `window` (a panel) shows.
pub(crate) fn root_of_window(window: &NSWindow) -> Option<NshView> {
    OPEN.with_borrow(|o| {
        o.iter()
            .find(|p| is_panel(&p.panel, window))
            .map(|p| p.root.clone())
    })
}

/// `event`'s point in `root`'s coordinates: over `root`'s window, or over
/// the panel of one of its overlays; `None` over another window.
pub(crate) fn event_point(root: &NshView, event: &NSEvent) -> Option<NSPoint> {
    let at = event.locationInWindow();
    let window = event.window(MainThreadMarker::from(root.ns()));
    let own = root.ns().window();
    match window {
        Some(w) if own.as_deref() == Some(&*w) => Some(root.ns().convertPoint_fromView(at, None)),
        Some(w) => OPEN.with_borrow(|o| {
            o.iter()
                .find(|p| &p.root == root && is_panel(&p.panel, &w))
                .map(|p| p.host.convertPoint_fromView(at, None))
        }),
        // An event of no window (a monitor's): where the window is.
        None => Some(root.ns().convertPoint_fromView(at, None)),
    }
}

/// While panels are open, presses beyond the root views are watched, and
/// while one of them can take the pointer, the pointer is followed for its
/// shadow to let it through (a click-through one always does).
fn follow_while_open() {
    let (open, takes) =
        OPEN.with_borrow(|o| (!o.is_empty(), o.iter().any(|p| !click_through(&p.view))));
    PRESS_MONITORS.with_borrow_mut(|m| {
        let presses =
            NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
        watch(m, open, presses, on_press, press_beyond_all)
    });
    POINTER_MONITORS.with_borrow_mut(|m| {
        let moves = NSEventMask::MouseMoved
            | NSEventMask::LeftMouseUp
            | NSEventMask::RightMouseUp
            | NSEventMask::OtherMouseUp;
        watch(m, takes, moves, |_| follow(), follow)
    });
}

/// Installs `monitors` for the events of `mask` while `on`, and removes them
/// otherwise: `local` hears this app's events, `global` another app's. A
/// headless app hears only its own: its panels are under every other
/// window, so what the user does there is never about them.
fn watch(
    monitors: &mut Vec<Retained<AnyObject>>,
    on: bool,
    mask: NSEventMask,
    local: fn(&NSEvent),
    global: fn(),
) {
    if !on {
        for monitor in monitors.drain(..) {
            // SAFETY: a monitor `NSEvent` returned.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
        return;
    }
    if !monitors.is_empty() {
        return;
    }
    let local = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit's event, alive while the handler runs.
        local(unsafe { event.as_ref() });
        event.as_ptr()
    });
    // SAFETY: the block returns the event it got; the monitor is removed
    // once `on` is false.
    monitors.extend(unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &local) });
    if nsh_platform_apple::headless::is_enabled() {
        return;
    }
    let global = RcBlock::new(move |_: NonNull<NSEvent>| global());
    monitors.extend(NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
        mask, &global,
    ));
}

/// Keeps `popup`'s panel click-through everywhere its overlay cannot take the
/// pointer (its shadow/motion margin, or the entire panel for a
/// `pointerEvents: none` overlay such as a `Tooltip`).
fn sync_pointer(popup: &Popup, at: NSPoint) {
    let takes = takes_pointer(popup, at);
    if popup.panel.ignoresMouseEvents() == takes {
        popup.panel.setIgnoresMouseEvents(!takes);
    }
}

/// Each panel takes the pointer only over its overlay's frame. Not while a
/// button is held: the press stays with the window it went to.
fn follow() {
    if NSEvent::pressedMouseButtons() != 0 {
        return;
    }
    let at = NSEvent::mouseLocation();
    let open: Vec<Rc<Popup>> = OPEN.with_borrow(|o| o.clone());
    for popup in open {
        sync_pointer(&popup, at);
    }
}

/// Whether `popup`'s panel takes the pointer at `at` (screen points): over
/// its overlay's frame, not only its shadow, and only while the overlay can
/// receive pointer events (never for `pointerEvents: none` overlays such as
/// tooltips).
fn takes_pointer(popup: &Popup, at: NSPoint) -> bool {
    if !popup.view.can_target() {
        return false;
    }
    let p = popup
        .host
        .convertPoint_fromView(popup.panel.convertPointFromScreen(at), None);
    let frame = popup.view.state().frame;
    (p.x as f32) >= frame.origin.x.0
        && (p.y as f32) >= frame.origin.y.0
        && (p.x as f32) < frame.origin.x.0 + frame.size.width.0
        && (p.y as f32) < frame.origin.y.0 + frame.size.height.0
}

/// The window a pointer at `at` (a point of `window`'s, from the bottom
/// left) lands in, and the point there: the panel of one of `window`'s
/// overlays where it takes the pointer (the newest on top), else
/// `window`. The test agent posts its pointer as the system would deliver
/// it.
#[cfg(feature = "dev")]
pub(crate) fn window_at(window: &NSWindow, at: NSPoint) -> (Retained<NSWindow>, NSPoint) {
    let screen = window.convertPointToScreen(at);
    OPEN.with_borrow(|o| {
        o.iter()
            .rev()
            .find(|p| &*p.owner == window && takes_pointer(p, screen))
            .map(|p| {
                let panel: Retained<NSWindow> = Retained::into_super(p.panel.clone());
                let local = panel.convertPointFromScreen(screen);
                (panel, local)
            })
    })
    .unwrap_or_else(|| (window.retain(), at))
}

/// A press in this app.
fn on_press(e: &NSEvent) {
    // Monitors run on the main thread.
    let window = MainThreadMarker::new().and_then(|mtm| e.window(mtm));
    pressed(window.as_deref(), e);
}

/// A press in this app, in `window`: beyond the root views of the panels'
/// windows unless it is on one of those panels or inside its own root view.
/// The user's own is none in an app a test drives
/// ([`crate::view::not_the_tests`]).
fn pressed(window: Option<&NSWindow>, e: &NSEvent) {
    let open: Vec<Rc<Popup>> = OPEN.with_borrow(|o| o.clone());
    let mut told: Vec<(u64, NodeId)> = Vec::new();
    for popup in open {
        if Surface::with_key(popup.surface).is_some_and(|s| crate::view::not_the_tests(&s, e)) {
            continue;
        }
        let on_panel = OPEN.with_borrow(|o| {
            o.iter().any(|p| {
                p.surface == popup.surface && window.is_some_and(|w| is_panel(&p.panel, w))
            })
        });
        let in_root = window.is_some_and(|w| std::ptr::eq::<NSWindow>(&*popup.owner, w)) && {
            let p = popup
                .root
                .ns()
                .convertPoint_fromView(e.locationInWindow(), None);
            let b = popup.root.ns().bounds();
            p.x >= 0.0 && p.y >= 0.0 && p.x < b.size.width && p.y < b.size.height
        };
        if on_panel || in_root || told.contains(&(popup.surface, popup.root_id)) {
            continue;
        }
        told.push((popup.surface, popup.root_id));
        press_beyond(popup.surface, popup.root_id);
    }
}

pub(crate) fn resign_key_unfocused() {
    let open: Vec<Rc<Popup>> = OPEN.with_borrow(|o| o.clone());
    if open.is_empty() {
        return;
    }
    let mut told: Vec<(u64, NodeId)> = Vec::new();
    for popup in &open {
        let own_key = popup.owner.isKeyWindow()
            || open
                .iter()
                .any(|p| p.owner == popup.owner && p.panel.isKeyWindow());
        if own_key || told.contains(&(popup.surface, popup.root_id)) {
            continue;
        }
        told.push((popup.surface, popup.root_id));
        press_beyond(popup.surface, popup.root_id);
    }
}

/// A press in another app: beyond every root view, but those of an app a
/// test drives, where only the agent presses.
fn press_beyond_all() {
    let mut told: Vec<(u64, NodeId)> =
        OPEN.with_borrow(|o| o.iter().map(|p| (p.surface, p.root_id)).collect());
    told.sort_unstable();
    told.dedup();
    for (surface, root) in told {
        if Surface::with_key(surface).is_some_and(|s| s.testing()) {
            continue;
        }
        press_beyond(surface, root);
    }
}

/// A press beyond root view `root` of surface `surface`: its overlays
/// watching presses hear `onPressOutside`. Where is not known in its
/// coordinates: a point past any overlay.
fn press_beyond(surface: u64, root: NodeId) {
    if let Some(surface) = Surface::with_key(surface) {
        let far = point(Points(-1.0e6), Points(-1.0e6));
        surface.control(|c| c.press_beyond_root_of(root, far));
    }
}

define_class!(
    /// An overlay's panel: it takes the keyboard while a view of the
    /// overlay has the focus ([`make_first_responder`]), never the main
    /// window's place.
    #[unsafe(super(NSPanel, NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NshPopupPanel"]
    struct PopupPanel;

    unsafe impl NSObjectProtocol for PopupPanel {}

    impl PopupPanel {
        /// The panel stays where [`place`] puts it. The overlay inside is
        /// already kept in its window's overlay area ([`overlay_area`]);
        /// only the clear room around it for shadows and motion may cross
        /// the menu bar, and AppKit's constraint would move the whole panel,
        /// the overlay with it, down off its anchor (#6657).
        #[unsafe(method(constrainFrameRect:toScreen:))]
        fn constrain_frame_rect(&self, frame: NSRect, _screen: Option<&NSScreen>) -> NSRect {
            frame
        }

        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }

        /// The panel's key state is its parent window's: while the panel
        /// is the key window, the window keeps its key appearance (its
        /// title bar buttons colored), as under AppKit's own popover
        /// windows, which answer the same. Without it, each menu item the
        /// pointer focuses and leaves greyed the window and colored it
        /// again (#5958). AppKit asks this private method; nothing public
        /// gives a child window's key state to its parent.
        #[unsafe(method(_sharesParentKeyState))]
        fn shares_parent_key_state(&self) -> bool {
            true
        }

        // While the panel is its own first responder, no view of the
        // overlay has the focus (one was blurred,
        // [`crate::input::release_focus`]): its keys and the menus' actions
        // (Copy, Select All) are the root view's, as they are while the
        // root is its window's first responder. Keys that come up from a
        // view of the overlay go on as AppKit's.
        #[unsafe(method_id(supplementalTargetForAction:sender:))]
        fn supplemental_target(
            &self,
            action: Sel,
            sender: Option<&AnyObject>,
        ) -> Option<Retained<AnyObject>> {
            match self
                .focus_root()
                .filter(|root| root.ns().respondsToSelector(action))
            {
                Some(root) => {
                    let root: Retained<NSView> = root.ns().retain();
                    Some(Retained::into_super(Retained::into_super(
                        Retained::into_super(root),
                    )))
                }
                // SAFETY: NSResponder's own lookup, which returns an object
                // or nil.
                None => unsafe {
                    msg_send![super(self), supplementalTargetForAction: action, sender: sender]
                },
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if !self.forward_key(sel!(keyDown:), event) {
                // SAFETY: NSWindow's own handling.
                let () = unsafe { msg_send![super(self), keyDown: event] };
            }
        }

        #[unsafe(method(keyUp:))]
        fn key_up(&self, event: &NSEvent) {
            if !self.forward_key(sel!(keyUp:), event) {
                // SAFETY: NSWindow's own handling.
                let () = unsafe { msg_send![super(self), keyUp: event] };
            }
        }

        #[unsafe(method(flagsChanged:))]
        fn flags_changed(&self, event: &NSEvent) {
            if !self.forward_key(sel!(flagsChanged:), event) {
                // SAFETY: NSWindow's own handling.
                let () = unsafe { msg_send![super(self), flagsChanged: event] };
            }
        }

        #[unsafe(method(becomeKeyWindow))]
        fn become_key_window(&self) {
            // SAFETY: NSWindow's own transition.
            let () = unsafe { msg_send![super(self), becomeKeyWindow] };
            key_changed(self);
        }

        #[unsafe(method(resignKeyWindow))]
        fn resign_key_window(&self) {
            // SAFETY: NSWindow's own transition.
            let () = unsafe { msg_send![super(self), resignKeyWindow] };
            key_changed(self);
            dispatch2::DispatchQueue::main().exec_async(resign_key_unfocused);
        }
    }
);

impl PopupPanel {
    /// The root view whose overlay the panel shows, while the panel is its
    /// own first responder: no view of the overlay has the focus.
    fn focus_root(&self) -> Option<NshView> {
        let window: &NSWindow = self;
        let own = window.firstResponder().is_some_and(|r| {
            std::ptr::eq(
                Retained::as_ptr(&r).cast::<u8>(),
                std::ptr::from_ref(window).cast(),
            )
        });
        own.then(|| root_of_window(window)).flatten()
    }

    /// Hands key event `event` to the root view's handler `sel` while the
    /// panel is its own first responder ([`Self::focus_root`]); whether it
    /// did.
    fn forward_key(&self, sel: Sel, event: &NSEvent) -> bool {
        let Some(root) = self.focus_root() else {
            return false;
        };
        // SAFETY: `sel` is one of NSResponder's key event handlers, which
        // take the event and return nothing; the root view (an `NshView`,
        // an NSResponder) answers each. The result is no object.
        let _: *mut AnyObject =
            unsafe { msg_send![root.ns(), performSelector: sel, withObject: event] };
        true
    }
}

/// [`PopupHost`]'s ivars: its surface's key and the root view whose
/// overlay it holds.
pub(crate) struct HostIvars {
    surface: u64,
    root: NodeId,
}

define_class!(
    /// The content view of an overlay's panel: holds the overlay's view in
    /// its root view's coordinates (its bounds' origin) and hands the
    /// pointer's events to that root view.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HostIvars]
    #[name = "NshPopupHost"]
    pub(crate) struct PopupHost;

    unsafe impl NSObjectProtocol for PopupHost {}

    impl PopupHost {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            false
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            Some(self.hit(point))
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.forward(sel!(mouseDown:), event);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.forward(sel!(mouseDragged:), event);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            self.forward(sel!(mouseUp:), event);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            self.forward(sel!(rightMouseDown:), event);
        }

        #[unsafe(method(rightMouseDragged:))]
        fn right_mouse_dragged(&self, event: &NSEvent) {
            self.forward(sel!(rightMouseDragged:), event);
        }

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, event: &NSEvent) {
            self.forward(sel!(rightMouseUp:), event);
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            self.forward(sel!(otherMouseDown:), event);
        }

        #[unsafe(method(otherMouseDragged:))]
        fn other_mouse_dragged(&self, event: &NSEvent) {
            self.forward(sel!(otherMouseDragged:), event);
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            self.forward(sel!(otherMouseUp:), event);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            if !self.passes_pointer() {
                self.forward(sel!(mouseMoved:), event);
            }
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            if !self.passes_pointer() {
                self.forward(sel!(mouseMoved:), event);
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, event: &NSEvent) {
            // Over the window again, or elsewhere: the window's own
            // tracking tells which. Click-through overlays (`pointerEvents: none`,
            // such as tooltips) never take the pointer from the root, so AppKit's
            // tracking-area exit must not clear the root's hover.
            if self.can_target_overlay() {
                self.forward(sel!(mouseExited:), event);
            }
        }

        #[unsafe(method(cursorUpdate:))]
        fn cursor_update(&self, event: &NSEvent) {
            if !self.passes_pointer() {
                self.forward(sel!(cursorUpdate:), event);
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            self.forward(sel!(scrollWheel:), event);
        }

        #[unsafe(method(magnifyWithEvent:))]
        fn magnify(&self, event: &NSEvent) {
            self.forward(sel!(magnifyWithEvent:), event);
        }

        #[unsafe(method(rotateWithEvent:))]
        fn rotate(&self, event: &NSEvent) {
            self.forward(sel!(rotateWithEvent:), event);
        }
    }
);

impl PopupHost {
    fn new(mtm: MainThreadMarker, surface: u64, root: NodeId) -> Retained<PopupHost> {
        let this = PopupHost::alloc(mtm).set_ivars(HostIvars { surface, root });
        // SAFETY: NSView's designated initializer.
        let host: Retained<PopupHost> = unsafe {
            msg_send![
                super(this),
                initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0))
            ]
        };
        // Moves, enters and exits over the panel, as over the root view.
        let options = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::CursorUpdate
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        // SAFETY: the owner (the host) outlives the tracking area, which it
        // holds itself.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                options,
                Some(&host),
                None,
            )
        };
        host.addTrackingArea(&area);
        host
    }

    /// The surface key and root node id this popup host forwards to.
    pub(crate) fn root_key(&self) -> (u64, NodeId) {
        (self.ivars().surface, self.ivars().root)
    }

    /// The root view whose overlay the host holds.
    pub(crate) fn root(&self) -> Option<NshView> {
        let surface = Surface::with_key(self.ivars().surface)?;
        crate::window::root_view(&surface, self.ivars().root)
    }

    /// Hands `event` to the root view's handler `sel`, as if it happened
    /// over it.
    fn forward(&self, sel: Sel, event: &NSEvent) {
        if let Some(root) = self.root() {
            // SAFETY: `sel` is one of NSResponder's event handlers, which
            // take the event and return nothing; the root view (an
            // `NshView`, an NSResponder) answers each.
            // The handlers return nothing: the result is no object.
            let _: *mut AnyObject =
                unsafe { msg_send![root.ns(), performSelector: sel, withObject: event] };
        }
    }

    /// The panel lets the pointer through (over the overlay's shadow): a
    /// tracking area still gets events then.
    fn passes_pointer(&self) -> bool {
        self.window().is_some_and(|w| w.ignoresMouseEvents())
    }

    /// Whether this host's overlay can receive pointer events (`false` for
    /// click-through overlays such as tooltips).
    fn can_target_overlay(&self) -> bool {
        OPEN.with_borrow(|o| {
            o.iter()
                .any(|p| std::ptr::eq(&*p.host, self) && p.view.can_target())
        })
    }

    /// What takes a press at `point` (in the panel's frame view): a hosted
    /// AppKit view of the overlay that nsh's picking lands on, else the
    /// host, which hands it to the root view.
    fn hit(&self, point: NSPoint) -> Retained<NSView> {
        let me = || Retained::<PopupHost>::from(self).into_super();
        let Some(root) = self.root() else {
            return me();
        };
        let outer = crate::view::superview(self);
        let p = self.convertPoint_fromView(point, outer.as_deref());
        let native = match crate::input::hit_target(&root, p.x as f32, p.y as f32) {
            Some(crate::input::HitTarget::Native(native)) => native,
            Some(crate::input::HitTarget::InteractiveGlass(content)) => {
                if crate::view::interactive_glass_event(self.mtm())
                    && content.window().as_deref() == self.window().as_deref()
                {
                    return content;
                }
                return me();
            }
            None => return me(),
        };
        // Only a view of this panel: the root's own are in its window.
        if native.window().as_deref() != self.window().as_deref() {
            return me();
        }
        let Some(holder) = crate::view::superview(&native) else {
            return me();
        };
        let q = holder.convertPoint_fromView(point, outer.as_deref());
        native.hitTest(q).unwrap_or_else(me)
    }
}

/// `surface`'s windows close or its view goes: their panels go with them.
pub(crate) fn clear(surface: &Surface) {
    let open: Vec<Rc<Popup>> = OPEN.with_borrow(|o| {
        o.iter()
            .filter(|p| p.surface == surface.key())
            .cloned()
            .collect()
    });
    for popup in open {
        close(&popup, false);
    }
    drop_spares(|s| s.surface == surface.key());
    surface.popups.areas.borrow_mut().clear();
    follow_while_open();
}

#[cfg(test)]
mod tests {
    use objc2_app_kit::{
        NSFloatingWindowLevel, NSNormalWindowLevel, NSScreenSaverWindowLevel, NSStatusWindowLevel,
    };

    use super::*;

    /// A card's `0 12px 32px` shadow (blur reaching 1.5 × 32 = 48) leaves
    /// its overlay by 36 above and 60 below: the panel's room above stays
    /// 36 + motion, not the 60 below, so it crosses the menu bar less often
    /// (#6657).
    #[test]
    fn a_downward_shadow_widens_the_room_below_only() {
        let (w, h) = (200.0, 100.0);
        let drawn = [-48.0, 12.0 - 48.0, w + 48.0, h + 12.0 + 48.0];
        assert_eq!(sides(drawn, w, h), [60.0, 48.0, 60.0, 72.0]);
    }

    #[test]
    fn an_overlay_drawing_nothing_past_its_frame_keeps_the_motion_room() {
        assert_eq!(
            sides([0.0, 0.0, 200.0, 100.0], 200.0, 100.0),
            [MOTION_ROOM; 4]
        );
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
    }

    fn insets(top: f64) -> NSEdgeInsets {
        NSEdgeInsets {
            top,
            left: 0.0,
            bottom: 0.0,
            right: 0.0,
        }
    }

    /// A 1512 × 982 screen, as its frame and its visible frame: the menu
    /// bar's 24 points at its top and a Dock of 70 at its bottom left out.
    fn screen() -> (NSRect, NSRect) {
        (
            rect(0.0, 0.0, 1512.0, 982.0),
            rect(0.0, 70.0, 1512.0, 888.0),
        )
    }

    #[test]
    fn windows_up_to_the_docks_level_keep_their_overlays_clear_of_the_dock_and_the_menu_bar() {
        for level in [
            NSNormalWindowLevel,
            NSFloatingWindowLevel,
            kCGDockWindowLevel as NSWindowLevel,
        ] {
            let (frame, visible) = screen();
            let area = overlay_area(frame, visible, insets(0.0), level);
            assert_eq!(area, visible, "level {level}");
        }
    }

    #[test]
    fn a_window_above_the_dock_and_the_menu_bar_shows_its_overlays_on_the_whole_screen() {
        for level in [NSStatusWindowLevel, NSScreenSaverWindowLevel, 1001] {
            let (frame, visible) = screen();
            let area = overlay_area(frame, visible, insets(0.0), level);
            assert_eq!(area, frame, "level {level}");
        }
    }

    /// The menu bar is drawn over a window between the Dock's level and its
    /// own: the Dock's side reaches the screen's edge, the top does not.
    #[test]
    fn a_window_above_the_dock_only_keeps_clear_of_the_menu_bar() {
        for level in [
            kCGDockWindowLevel as NSWindowLevel + 1,
            kCGMainMenuWindowLevel as NSWindowLevel,
        ] {
            let (frame, visible) = screen();
            let area = overlay_area(frame, visible, insets(0.0), level);
            assert_eq!(area, rect(0.0, 0.0, 1512.0, 958.0), "level {level}");
        }
    }

    /// The camera housing's strip stays out of the area of a window above
    /// the menu bar.
    #[test]
    fn a_notch_stays_out_of_a_window_above_the_menu_bars_area() {
        let frame = rect(0.0, 0.0, 1512.0, 982.0);
        let visible = rect(0.0, 70.0, 1512.0, 875.0);
        let area = overlay_area(frame, visible, insets(37.0), NSStatusWindowLevel);
        assert_eq!(area, rect(0.0, 0.0, 1512.0, 945.0));
    }

    /// A Dock on the left of a screen right of the main one, lower than it.
    #[test]
    fn a_dock_on_a_side_of_another_screen_is_left_out_only_below_its_level() {
        let frame = rect(1512.0, -200.0, 1920.0, 1080.0);
        let visible = rect(1576.0, -200.0, 1856.0, 1055.0);
        let normal = overlay_area(frame, visible, insets(0.0), NSNormalWindowLevel);
        assert_eq!(normal, visible);
        let above = overlay_area(frame, visible, insets(0.0), NSStatusWindowLevel);
        assert_eq!(above, frame);
    }
}
