//! Overlays shown beyond their window: the anchored overlays of a window's
//! root view (menus, popovers, a select's list, tooltips) each in a popup
//! window of its own, so that they reach past the window's edges as the
//! system's own menus do. A window is the surface's top-level window or a
//! window of the app's own ([`crate::app_window`]: under the desktop window
//! model, every window an app shows), while it is shown.
//!
//! - **Room**: as a window shows, moves, or changes display, scale or work
//!   area ([`window_moved`]; once a drag or a resize by hand settles), the
//!   core hears the work area of its display in its root view's coordinates
//!   (`EngineControl::set_root_overlay_area`). The core places that root
//!   view's anchored overlays there instead of in the root view, and marks
//!   them shown beyond it ([`nsh_core::ViewProps::beyond_root`]): the one
//!   thing this module goes by.
//! - **Where they are**: such an overlay's view stays where the core put it,
//!   a child of its window's root view at its frame in that root view's
//!   coordinates, so its focus, keys and hit testing are its window's as
//!   before; UI Automation exposes it under the popup window, a tree of its
//!   own beside its window's ([`exposed`], [`overlay_of`]), as a system
//!   menu's is. Only its drawing moves: the window's pass leaves it
//!   out and its changes are no damage of the window
//!   ([`NshView::in_popup`]); a borderless popup window draws it whole
//!   ([`crate::render::popup_frame`]), see-through elsewhere, when its
//!   subtree changed ([`NshView::changes`]) or the window is drawn whole.
//!   The popup covers what the overlay draws as it draws it now (its frame,
//!   transform, shadows and outline: [`crate::render::drawn_area`]), with
//!   room for motion, and follows it as each frame moves or grows it (a
//!   layout animation, an enter transition), between batches too.
//! - **Input**: the popup never activates (`WS_EX_NOACTIVATE`,
//!   `MA_NOACTIVATE`): its window keeps the keyboard. Over the overlay's
//!   frame its mouse, touch and pen input is its window's at the same point
//!   of the root view ([`crate::window::popup_message`]); around it (the
//!   shadow, the room for motion) the press goes to the window below it, of
//!   any process, as on a system menu's shadow ([`pass_around`]). A press beyond
//!   both (the window's frame, another app) reaches the core as
//!   `EngineControl::press_beyond_root_of`, for that window's overlays only.
//! - **Screenshots**: a test's picture of the window ([`crate::synth`]) has
//!   them as the screen has. The system composes the popup windows over the
//!   window, and a picture of the window alone leaves them out: the picture
//!   composes each of them over the window's part of it ([`shown_past`]).
//!
//! Every view's windows do this, a top-level view's and an embedded
//! view's alike. An embedded view's popups belong to the host's top-level
//! window (a popup's owner is always a top-level window) and follow it as
//! the host's root window reports its moves (`WM_NSH_ROOT`).

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use nsh_core::{Bounds, NodeId, Points, ROOT_ID, Size, geometry::point};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{
            BeginPaint, ClientToScreen, EndPaint, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST,
            MONITORINFO, MonitorFromWindow, PAINTSTRUCT, ScreenToClient,
        },
        System::Threading::GetCurrentThreadId,
        UI::WindowsAndMessaging::*,
    },
    core::{PCWSTR, w},
};

use crate::{compose::Composition, render::PopupDrawn, surface::Surface, view::NshView};

/// Room a popup keeps around what its overlay draws, in points, so that a
/// few frames of motion fit without moving the popup each frame.
const MOTION_ROOM: f32 = 12.0;

/// A popup much larger than what its overlay draws (by this factor in
/// area) shrinks to it: an exit animation that grew it ended.
const SHRINK_FACTOR: i64 = 4;

const CLASS: PCWSTR = w!("NshPopup");

/// How often the cursor is looked at while a popup shows (a frame at
/// 60 Hz), as [`crate::box_none`] does.
const FOLLOW_MS: u32 = 16;

thread_local! {
    /// The popups open on this thread: none, and a view's change asks
    /// nothing more ([`NshView::in_popup`]).
    static OPEN: Cell<usize> = const { Cell::new(0) };
    /// The popups that show, with their surfaces: what the cursor's timer
    /// looks at ([`pass_around`]).
    static SHOWN: RefCell<Vec<(isize, Weak<Surface>)>> = const { RefCell::new(Vec::new()) };
    /// The cursor's timer, while a popup shows.
    static TIMER: Cell<usize> = const { Cell::new(0) };
    #[cfg(test)]
    static PRESS_BEYOND_LOG: RefCell<Vec<NodeId>> = const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(crate) fn take_press_beyond_for_test() -> Vec<NodeId> {
    PRESS_BEYOND_LOG.with_borrow_mut(std::mem::take)
}

/// Starts the cursor's timer while a popup shows, stops it otherwise.
fn follow_cursor() {
    let any = SHOWN.with_borrow(|s| !s.is_empty());
    let timer = TIMER.get();
    if any && timer == 0 {
        // SAFETY: a thread timer (no window) with a callback of the right
        // signature; this thread's message loop dispatches it.
        let id = unsafe { SetTimer(None, 0, FOLLOW_MS, Some(tick)) };
        TIMER.set(id);
    } else if !any && timer != 0 {
        // SAFETY: a thread timer this thread made.
        let _ = unsafe { KillTimer(None, timer) };
        TIMER.set(0);
    }
}

unsafe extern "system" fn tick(_: HWND, _: u32, _: usize, _: u32) {
    pass_around();
}

/// Each popup that shows takes the pointer over its overlay's frame and
/// passes it elsewhere: a press on its shadow or the room around reaches
/// the window below it, of any process, as on a system menu's shadow.
/// `WM_NCHITTEST`'s `HTTRANSPARENT` does this for the windows of this
/// thread (its own window most of the time). Over another process's window
/// it takes `WS_EX_TRANSPARENT`, which needs a layered window: the popup is
/// layered only then ([`set_crossing`]). A layered window on the screen
/// makes the system compose the whole monitor another way; with a window
/// presenting its own frames (a GPU view's) it flashed the monitor as the
/// popup opened and closed (#5979). A press held stays with the window it
/// went to.
fn pass_around() {
    if crate::box_none::button_held() {
        return;
    }
    let mut cursor = POINT::default();
    // SAFETY: an out value.
    if unsafe { GetCursorPos(&mut cursor) }.is_err() {
        return;
    }
    let shown = SHOWN.with_borrow(|s| s.clone());
    for (key, surface) in shown {
        let Some(surface) = surface.upgrade() else {
            continue;
        };
        let hwnd = HWND(key as _);
        let takes = takes_point(&surface, hwnd, cursor);
        // SAFETY: a plain read of a window of this thread's style.
        let passing =
            unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32 & WS_EX_TRANSPARENT.0 != 0;
        set_crossing(hwnd, !takes && over_other_thread(hwnd, cursor));
        // It passed the pointer until now: the move that brought it over
        // the overlay went to the window below, so it reports it itself.
        if passing && takes {
            report_pointer(hwnd, cursor);
        }
    }
}

/// Whether `cursor` is over popup `hwnd` with a window of another thread
/// under it there: one its `HTTRANSPARENT` cannot pass the pointer to.
fn over_other_thread(hwnd: HWND, cursor: POINT) -> bool {
    let mut rect = RECT::default();
    // SAFETY: plain reads; the hit test skips this popup where it answers
    // `HTTRANSPARENT` (or has `WS_EX_TRANSPARENT`), finding the window below.
    unsafe {
        if GetWindowRect(hwnd, &mut rect).is_err()
            || cursor.x < rect.left
            || cursor.y < rect.top
            || cursor.x >= rect.right
            || cursor.y >= rect.bottom
        {
            return false;
        }
        let below = WindowFromPoint(cursor);
        if below.is_invalid() || below == hwnd {
            return false;
        }
        GetWindowThreadProcessId(below, None) != GetCurrentThreadId()
    }
}

/// Makes popup `hwnd` pass the pointer to any process's window
/// (`WS_EX_LAYERED | WS_EX_TRANSPARENT`) or be a plain window again.
fn set_crossing(hwnd: HWND, crossing: bool) {
    let bits = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
    // SAFETY: plain reads and writes of a window of this thread's styles.
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let next = if crossing { ex | bits } else { ex & !bits };
        if next == ex {
            return;
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next as isize);
    }
    if crossing {
        // A layered window shows nothing until it is given an opacity.
        crate::shell::opaque_layer(hwnd);
    }
}

/// Whether the thread shows any popup.
pub(crate) fn any_open() -> bool {
    OPEN.with(|o| o.get() > 0)
}

/// The popups shown for the overlays of window `hwnd` that show beyond it,
/// each drawn now as its frames draw it ([`snapshot`]), with its rectangle
/// on the screen (pixels). For a picture of the window ([`crate::synth`]):
/// the system composes these over what lies under them, the window among
/// it, and what it composes of the window alone leaves them out.
#[cfg(feature = "dev")]
pub(crate) fn shown_past(surface: &Rc<Surface>, hwnd: HWND) -> Vec<(crate::render::Pixels, RECT)> {
    surface
        .popups
        .list
        .borrow()
        .iter()
        .filter(|p| p.host.hwnd == hwnd && p.shown.get())
        .filter_map(|p| snapshot(surface, p).map(|pixels| (pixels, p.rect.get())))
        .collect()
}

/// Popup `popup`'s overlay drawn as its window's frames draw it, into a
/// picture as large as its window that keeps what shows through it (BGRA,
/// premultiplied), instead of into the window: for a test's screenshot of
/// the window the overlay shows over. `None` without a device.
#[cfg(feature = "dev")]
fn snapshot(surface: &Rc<Surface>, popup: &Popup) -> Option<crate::render::Pixels> {
    let gfx = crate::gfx::get().ok()?;
    let rect = popup.rect.get();
    let size = (
        (rect.right - rect.left).max(1) as u32,
        (rect.bottom - rect.top).max(1) as u32,
    );
    let scale = popup.scale.get();
    let target = crate::render::target_bitmap(&gfx.dc, size, scale).ok()?;
    let inset = inset(&popup.view, client_origin(popup.host.hwnd), rect, scale);
    crate::render::draw_popup(
        surface,
        &gfx,
        &target,
        popup.hwnd,
        &popup.view,
        (scale, size),
        inset,
        false,
    )
    .ok()?;
    crate::render::read_back(&gfx.dc, &target, crate::render::whole_rect(size)).ok()
}

/// The popup windows of a surface's overlays shown beyond their windows.
#[derive(Default)]
pub(crate) struct Popups {
    list: RefCell<Vec<Rc<Popup>>>,
    /// The area last told to the core for each shown window's root view, in
    /// its coordinates.
    areas: RefCell<Vec<(NodeId, HWND, Bounds<Points>)>>,
    /// A window of the surface is dragged or sized by hand: its room is told
    /// once that ends ([`size_move`]).
    size_moving: Cell<bool>,
}

/// A shown window whose root view's overlays may show beyond it.
#[derive(Clone)]
struct Host {
    /// Its root view's node: `ROOT_ID`, or a window's dialog root.
    root: NodeId,
    hwnd: HWND,
    view: NshView,
}

impl Host {
    /// Its pixels per point.
    fn scale(&self, surface: &Surface) -> f32 {
        scale_of(surface, self.root, self.hwnd)
    }
}

/// The pixels per point of window `hwnd`, which shows root view `root`.
fn scale_of(surface: &Surface, root: NodeId, hwnd: HWND) -> f32 {
    match root {
        ROOT_ID => surface.scale(),
        _ => crate::window::dpi(hwnd) as f32 / 96.0,
    }
}

/// What a popup's last presented frame drew: its view stamp, the surface's
/// whole-window stamp, and its host's client origin in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Drawn {
    view: u64,
    whole: u64,
    host_origin: (i32, i32),
}

/// An overlay shown beyond its window, and its popup window.
struct Popup {
    view: NshView,
    /// The window its overlay belongs to.
    host: Host,
    hwnd: HWND,
    /// What shows the popup: see-through where the overlay draws nothing.
    composition: Rc<Composition>,
    swap: RefCell<Option<crate::gfx::SwapChain>>,
    target_scale: Cell<f32>,
    /// The popup's rectangle, in screen pixels, and its scale.
    rect: Cell<RECT>,
    scale: Cell<f32>,
    /// The change stamp of the view its last frame drew
    /// ([`NshView::changes`]), the surface's whole-window change then
    /// ([`Surface::whole_change`]), and the host client origin in screen pixels;
    /// none before its first frame, or when it must be drawn again whatever changed.
    drawn: Cell<Option<Drawn>>,
    /// It was shown (after its first frame).
    shown: Cell<bool>,
}

/// What a popup window's `GWLP_USERDATA` points to.
struct PopupData {
    surface: Weak<Surface>,
    /// Its overlay's window: its root view, and its native window.
    root: NodeId,
    owner: HWND,
    /// A mouse button went down in it and has not come up.
    pressed: Cell<bool>,
    last_press: Cell<Option<crate::window::MousePress>>,
}

/// Whether window `hwnd` shows now: its overlays have somewhere to be.
fn showing(hwnd: HWND) -> bool {
    // SAFETY: plain queries; a window that is gone shows nothing.
    unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() }
}

/// Whether the surface's own window may show its overlays beyond it: a
/// shown window, top-level (under the desktop window model it never shows)
/// or embedded in a host's.
fn main_hosts(surface: &Surface) -> bool {
    let main = surface.hwnd();
    !main.is_invalid() && showing(main)
}

/// The shown windows whose overlays may show beyond them.
fn hosts(surface: &Surface) -> Vec<Host> {
    let mut hosts: Vec<Host> = crate::app_window::hosts(surface)
        .into_iter()
        .filter(|(_, hwnd, _)| showing(*hwnd))
        .map(|(root, hwnd, view)| Host { root, hwnd, view })
        .collect();
    if main_hosts(surface) {
        hosts.push(Host {
            root: ROOT_ID,
            hwnd: surface.hwnd(),
            view: surface.root.clone(),
        });
    }
    hosts
}

/// Whether root view `view` shows an overlay beyond it.
fn shows_beyond(view: &NshView) -> bool {
    view.with_children(|children| children.iter().any(|v| v.state().props.beyond_root))
}

/// Whether a shown window's root view shows an overlay beyond it, found
/// without allocating: what most batches end with is none.
fn any_beyond(surface: &Surface) -> bool {
    (main_hosts(surface) && shows_beyond(&surface.root))
        || crate::app_window::hosts_any(surface, |hwnd, view| showing(hwnd) && shows_beyond(view))
}

/// Whether `hwnd` is the popup window of one of `surface`'s overlays.
pub(crate) fn is_popup_of(surface: &Surface, hwnd: HWND) -> bool {
    surface.popups.list.borrow().iter().any(|p| p.hwnd == hwnd)
}

/// Whether `hwnd` is a popup window belonging specifically to host window `host`.
pub(crate) fn is_popup_of_host(surface: &Surface, host: HWND, hwnd: HWND) -> bool {
    surface
        .popups
        .list
        .borrow()
        .iter()
        .any(|p| p.hwnd == hwnd && p.host.hwnd == host)
}

/// An open popup as UI Automation exposes it: a tree of its own under its
/// popup window ([`crate::access`]).
pub(crate) struct Exposed {
    /// The overlay's view: the tree's root.
    pub(crate) view: NshView,
    /// The popup window, which hosts the tree.
    pub(crate) hwnd: HWND,
    /// The overlay's window: its root view's node (whose keyboard focus the
    /// overlay's views share), native window and scale, which its views'
    /// screen rectangles are in.
    pub(crate) host_root: NodeId,
    pub(crate) host_hwnd: HWND,
    pub(crate) host_scale: f32,
}

/// The open popup of overlay `id`, as UI Automation exposes it.
pub(crate) fn exposed(surface: &Surface, id: NodeId) -> Option<Exposed> {
    let list = surface.popups.list.borrow();
    let popup = list.iter().find(|p| p.view.id() == id)?;
    Some(Exposed {
        view: popup.view.clone(),
        hwnd: popup.hwnd,
        host_root: popup.host.root,
        host_hwnd: popup.host.hwnd,
        host_scale: popup.host.scale(surface),
    })
}

/// The overlay node ids of open popups exposed as UI Automation roots.
pub(crate) fn exposed_ids(surface: &Surface) -> Vec<NodeId> {
    surface.popups.list.try_borrow().map_or_else(
        |_| Vec::new(),
        |list| list.iter().map(|p| p.view.id()).collect(),
    )
}

/// The overlay whose open popup draws `view` (it, or a view around it),
/// if one does.
pub(crate) fn overlay_of(surface: &Surface, view: &NshView) -> Option<NshView> {
    if !any_open() {
        return None;
    }
    let list = surface.popups.list.borrow();
    let mut at = Some(view.clone());
    while let Some(v) = at {
        if v.state().props.beyond_root && list.iter().any(|p| p.view == v) {
            return Some(v);
        }
        at = v.parent_view();
    }
    None
}

/// The overlay popup window `hwnd` shows, by its node.
fn overlay_in(surface: &Surface, hwnd: HWND) -> Option<NodeId> {
    surface
        .popups
        .list
        .borrow()
        .iter()
        .find(|p| p.hwnd == hwnd)
        .map(|p| p.view.id())
}

/// Opens a popup for each overlay a shown window's root view shows beyond
/// it, places the open ones where their overlays draw now, and closes the
/// ones whose overlay left its root view, is no longer beyond it, or whose
/// window hid. After each batch and each move of a window.
pub(crate) fn sync(surface: &Rc<Surface>) {
    if surface.popups.list.borrow().is_empty() && !any_beyond(surface) {
        return;
    }
    let hosts = hosts(surface);
    let mut wanted: Vec<(NshView, &Host)> = Vec::new();
    for host in &hosts {
        host.view.with_children(|children| {
            for view in children {
                if view.state().props.beyond_root {
                    wanted.push((view.clone(), host));
                }
            }
        });
    }
    let gone: Vec<Rc<Popup>> = {
        let mut list = surface.popups.list.borrow_mut();
        let (keep, gone) = list.drain(..).partition(|p| {
            wanted
                .iter()
                .any(|(v, h)| *v == p.view && h.hwnd == p.host.hwnd)
        });
        *list = keep;
        gone
    };
    for popup in gone {
        close(&popup);
    }
    for (view, host) in wanted {
        let open_one = surface
            .popups
            .list
            .borrow()
            .iter()
            .find(|p| p.view == view)
            .cloned();
        match open_one {
            Some(popup) => follow(surface, &popup),
            None => {
                let scale = host.scale(surface);
                let needed = needed_rect(&view, client_origin(host.hwnd), scale);
                if let Some(popup) = open(surface, host.clone(), &view, roomy(needed, scale), scale)
                {
                    surface.popups.list.borrow_mut().push(popup);
                }
            }
        }
    }
}

/// Moves and sizes `popup` to cover what its overlay draws now, when its
/// rectangle no longer does (or is much larger than it); it is drawn whole
/// again then.
fn follow(surface: &Surface, popup: &Popup) {
    let scale = popup.host.scale(surface);
    let needed = needed_rect(&popup.view, client_origin(popup.host.hwnd), scale);
    let current = popup.rect.get();
    let rescaled = (popup.scale.replace(scale) - scale).abs() > f32::EPSILON;
    if !rescaled && contains(&current, &needed) && !much_larger(&current, &needed) {
        return;
    }
    let rect = roomy(needed, scale);
    popup.rect.set(rect);
    place(popup.hwnd, rect);
    popup.drawn.set(None);
}

/// A window showed, hid, moved, or changed display, scale or work area:
/// the core hears the room each shown window has for its overlays (unless
/// one is dragged or sized by hand: once that ends), and the popups follow
/// their windows.
pub(crate) fn window_moved(surface: &Rc<Surface>) {
    if !surface.popups.size_moving.get() {
        tell_areas(surface, &hosts(surface));
    }
    sync(surface);
    let hwnds: Vec<HWND> = surface
        .popups
        .list
        .borrow()
        .iter()
        .filter(|popup| {
            let origin = client_origin(popup.host.hwnd);
            popup
                .drawn
                .get()
                .is_none_or(|drawn| drawn.host_origin != (origin.x, origin.y))
        })
        .map(|popup| popup.hwnd)
        .collect();
    for hwnd in hwnds {
        // SAFETY: posts a custom wake message to a popup window owned by this thread.
        let _ = unsafe {
            PostMessageW(
                Some(hwnd),
                crate::window::WM_NSH_PAINT,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }
}

/// A window of `surface` started (`true`) or ended being dragged or sized
/// by hand (`WM_ENTERSIZEMOVE` / `WM_EXITSIZEMOVE`): each step of it moves
/// the room in the root view's coordinates, which the core hears once it
/// ends. A press on the window's frame closed its overlays already.
pub(crate) fn size_move(surface: &Surface, moving: bool) {
    surface.popups.size_moving.set(moving);
}

/// Draws the popups whose overlays changed since their last frame (or the
/// whole window was asked for), following where they draw now, and shows
/// the ones drawn for the first time; closes the ones whose overlay left
/// between batches (a removal animation ended). Returns `true` when a popup
/// encountered GPU device loss so the caller schedules a bounded retry.
pub(crate) fn paint(surface: &Rc<Surface>, origin_hwnd: Option<HWND>) -> bool {
    let count = surface.popups.list.borrow().len();
    if count == 0 {
        return false;
    }
    if surface
        .popups
        .list
        .borrow()
        .iter()
        .any(|p| !still_beyond(p))
    {
        sync(surface);
    }
    let whole = surface.whole_change();
    for i in 0..count {
        let Some(popup) = surface.popups.list.borrow().get(i).cloned() else {
            break;
        };
        let origin = client_origin(popup.host.hwnd);
        let stamp = Drawn {
            view: popup.view.changes(),
            whole,
            host_origin: (origin.x, origin.y),
        };
        if popup.drawn.get() == Some(stamp) {
            continue;
        }
        // A layout animation or a transition moves and sizes the overlay
        // frame by frame, with no batch: the popup follows.
        follow(surface, &popup);
        let r = popup.rect.get();
        let size = (
            (r.right - r.left).max(1) as u32,
            (r.bottom - r.top).max(1) as u32,
        );
        let drawn = crate::render::popup_frame(
            surface,
            crate::render::PopupFrame {
                view: &popup.view,
                hwnd: popup.hwnd,
                base: &popup.composition,
                swap: &mut popup.swap.borrow_mut(),
                target_scale: &popup.target_scale,
                size,
                scale: popup.scale.get(),
                inset: inset(&popup.view, origin, r, popup.scale.get()),
                origin_hwnd,
            },
        );
        // Deferred: drawn when the swap chain has room (`WM_NSH_PAINT` to
        // the popup). DeviceLost: stop the pass immediately so the host
        // retries with bounded backoff. Failed: tried again on the next frame.
        match drawn {
            PopupDrawn::Shown => {}
            PopupDrawn::DeviceLost => return true,
            PopupDrawn::Deferred | PopupDrawn::Failed => continue,
        }
        popup.drawn.set(Some(stamp));
        if !popup.shown.replace(true) {
            // SAFETY: a plain call on a window of this thread.
            let _ = unsafe { ShowWindow(popup.hwnd, SW_SHOWNOACTIVATE) };
            let weak = Rc::downgrade(surface);
            SHOWN.with_borrow_mut(|s| s.push((popup.hwnd.0 as isize, weak)));
            follow_cursor();
            pass_around();
        }
    }
    false
}

/// Whether `popup`'s overlay is still shown beyond its window's shown root
/// view.
fn still_beyond(popup: &Popup) -> bool {
    popup.view.parent_view().as_ref() == Some(&popup.host.view)
        && popup.view.state().props.beyond_root
        && showing(popup.host.hwnd)
}

/// The device was lost: drop every popup's stale swap chain so its next frame
/// recreates it cleanly.
pub(crate) fn device_lost(surface: &Surface) {
    for popup in surface.popups.list.borrow().iter() {
        popup.drawn.set(None);
        // `popup_frame` holds the currently painting popup's `swap` mutably
        // after clearing it; `try_borrow_mut` avoids re-borrowing that slot.
        if let Ok(mut swap) = popup.swap.try_borrow_mut() {
            swap.take();
        }
    }
}

/// Whether the overlay of popup `hwnd` is at `screen` (a point on the
/// screen): its frame, where its views take the pointer. Elsewhere (its
/// shadow, the room for motion, or `pointerEvents: none`) the popup lets
/// the pointer through.
fn popup_takes_point(view: &NshView, origin: POINT, scale: f32, screen: POINT) -> bool {
    let state = view.state();
    if state.props.pointer_events == nsh_core::PointerEvents::None {
        return false;
    }
    let (x, y) = (
        (screen.x - origin.x) as f32 / scale,
        (screen.y - origin.y) as f32 / scale,
    );
    let frame = state.frame;
    x >= frame.origin.x.0
        && y >= frame.origin.y.0
        && x < frame.origin.x.0 + frame.size.width.0
        && y < frame.origin.y.0 + frame.size.height.0
}

fn takes_point(surface: &Surface, hwnd: HWND, screen: POINT) -> bool {
    let list = surface.popups.list.borrow();
    let Some(popup) = list.iter().find(|p| p.hwnd == hwnd) else {
        return false;
    };
    popup_takes_point(
        &popup.view,
        client_origin(popup.host.hwnd),
        popup.scale.get(),
        screen,
    )
}

/// A press beyond window `hwnd`'s client area and its overlays' popups (its
/// frame, another app): its overlays watching presses hear
/// `onPressOutside`, at the pointer in its root view; the app's other
/// windows' stay.
pub(crate) fn press_beyond(surface: &Surface, hwnd: HWND) {
    let root = surface
        .popups
        .list
        .borrow()
        .iter()
        .find(|p| p.host.hwnd == hwnd)
        .map(|p| p.host.root);
    let Some(root) = root else {
        return;
    };
    let scale = scale_of(surface, root, hwnd);
    let mut p = POINT::default();
    // SAFETY: a local out value.
    let _ = unsafe { GetCursorPos(&mut p) };
    let origin = client_origin(hwnd);
    let page = point(
        Points((p.x - origin.x) as f32 / scale),
        Points((p.y - origin.y) as f32 / scale),
    );
    #[cfg(test)]
    PRESS_BEYOND_LOG.with_borrow_mut(|log| log.push(root));
    surface.control(|c| c.press_beyond_root_of(root, page));
}

/// The pointer left window `hwnd` (a window, or one of its overlays'
/// popups): when for a popup of its window's overlays, that popup reports
/// where the pointer is after the leave being handled (which may come after
/// the popup's first move), and this says so.
pub(crate) fn pointer_left_for_popup(surface: &Surface, hwnd: HWND) -> bool {
    let mut p = POINT::default();
    // SAFETY: plain calls with a local out value.
    let under = unsafe {
        if GetCursorPos(&mut p).is_err() {
            return false;
        }
        WindowFromPoint(p)
    };
    let ours = surface
        .popups
        .list
        .borrow()
        .iter()
        .any(|p| p.hwnd == under && p.host.hwnd == hwnd);
    if !ours {
        return false;
    }
    report_pointer(under, p);
    true
}

/// Popup `hwnd` reports the pointer at `screen` (a posted move, so it comes
/// after what is queued): where a move it did not get left it.
fn report_pointer(hwnd: HWND, screen: POINT) {
    let mut p = screen;
    // SAFETY: plain calls on a window of this thread.
    unsafe {
        let _ = ScreenToClient(hwnd, &mut p);
        let _ = PostMessageW(
            Some(hwnd),
            WM_MOUSEMOVE,
            WPARAM(0),
            LPARAM(((p.y as u16 as isize) << 16) | p.x as u16 as isize),
        );
    }
}

/// Closes the popups of window `hwnd`'s overlays, and lets go of its room
/// (it goes).
pub(crate) fn clear(surface: &Surface, hwnd: HWND) {
    let gone: Vec<Rc<Popup>> = {
        let mut list = surface.popups.list.borrow_mut();
        let (gone, keep) = list.drain(..).partition(|p| p.host.hwnd == hwnd);
        *list = keep;
        gone
    };
    for popup in gone {
        close(&popup);
    }
    let mut areas = surface.popups.areas.borrow_mut();
    if let Some(i) = areas.iter().position(|(_, h, _)| *h == hwnd) {
        let (root, _, _) = areas.swap_remove(i);
        surface.control(|c| c.set_root_overlay_area(root, None));
    }
}

/// The screen position of `hwnd`'s client area.
pub(crate) fn client_origin(hwnd: HWND) -> POINT {
    let mut p = POINT::default();
    // SAFETY: a plain call with a local out value.
    let _ = unsafe { ClientToScreen(hwnd, &mut p) };
    p
}

/// Tells the core the work area of each shown window's display, in its root
/// view's coordinates, where it places that root view's anchored overlays;
/// and that the windows that hid or went have none.
fn tell_areas(surface: &Surface, hosts: &[Host]) {
    let mut areas = surface.popups.areas.borrow_mut();
    let before = std::mem::take(&mut *areas);
    for host in hosts {
        let Some(area) = work_area(host, host.scale(surface)) else {
            continue;
        };
        areas.push((host.root, host.hwnd, area));
        if !before.iter().any(|&(r, _, a)| r == host.root && a == area) {
            surface.control(|c| c.set_root_overlay_area(host.root, Some(area)));
        }
    }
    for (root, _, _) in before {
        if !areas.iter().any(|(r, _, _)| *r == root) {
            surface.control(|c| c.set_root_overlay_area(root, None));
        }
    }
}

/// The work area of `host`'s display, in its root view's coordinates.
fn work_area(host: &Host, scale: f32) -> Option<Bounds<Points>> {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain calls; `info` is a local out value of the right size.
    let ok = unsafe {
        let monitor = MonitorFromWindow(host.hwnd, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info).as_bool()
    };
    if !ok {
        return None;
    }
    let origin = client_origin(host.hwnd);
    let work = info.rcWork;
    Some(nsh_core::geometry::bounds(
        point(
            Points((work.left - origin.x) as f32 / scale),
            Points((work.top - origin.y) as f32 / scale),
        ),
        Size::new(
            Points((work.right - work.left) as f32 / scale),
            Points((work.bottom - work.top) as f32 / scale),
        ),
    ))
}

/// The screen rectangle (whole pixels) of what `view` and its subtree draw
/// now, at its frame in the root view whose client area is at `origin`:
/// its bounds, out by its shadows and outline ([`crate::render::drawn_area`]),
/// through its own transform (a transition's scale or slide), joined with
/// that area untransformed: an entry that scales up to 1 (0.96 → 1) or
/// slides into its frame then fits from its first frame, so the popup is
/// not moved and redrawn mid-animation (#6251). Its bounds where that is
/// not known (an item it hosts unclipped, a 3D transform).
fn needed_rect(view: &NshView, origin: POINT, scale: f32) -> RECT {
    let (frame, transform) = {
        let state = view.state();
        (state.frame, state.transform())
    };
    let (w, h) = (frame.size.width.0, frame.size.height.0);
    let mut area = crate::render::drawn_area(view).unwrap_or(crate::render::rect_f(0.0, 0.0, w, h));
    if let Some(t) = transform.filter(|t| t.is_affine()) {
        let mapped = crate::compose::map_bounds(&t.to_3x2(), &area);
        area.left = area.left.min(mapped.left);
        area.top = area.top.min(mapped.top);
        area.right = area.right.max(mapped.right);
        area.bottom = area.bottom.max(mapped.bottom);
    }
    RECT {
        left: origin.x + ((frame.origin.x.0 + area.left) * scale).floor() as i32,
        top: origin.y + ((frame.origin.y.0 + area.top) * scale).floor() as i32,
        right: origin.x + ((frame.origin.x.0 + area.right) * scale).ceil() as i32,
        bottom: origin.y + ((frame.origin.y.0 + area.bottom) * scale).ceil() as i32,
    }
}

/// `needed` out by [`MOTION_ROOM`] on each side.
fn roomy(needed: RECT, scale: f32) -> RECT {
    let room = (MOTION_ROOM * scale).ceil() as i32;
    RECT {
        left: needed.left - room,
        top: needed.top - room,
        right: needed.right + room,
        bottom: needed.bottom + room,
    }
}

fn contains(outer: &RECT, inner: &RECT) -> bool {
    outer.left <= inner.left
        && outer.top <= inner.top
        && outer.right >= inner.right
        && outer.bottom >= inner.bottom
}

/// Whether `current` is more than [`SHRINK_FACTOR`] times `needed`'s area.
fn much_larger(current: &RECT, needed: &RECT) -> bool {
    let area =
        |r: &RECT| i64::from((r.right - r.left).max(1)) * i64::from((r.bottom - r.top).max(1));
    area(current) > area(needed) * SHRINK_FACTOR
}

/// Where `view`'s frame starts in its popup at `rect`, in points.
fn inset(view: &NshView, origin: POINT, rect: RECT, scale: f32) -> (f32, f32) {
    let frame = view.state().frame;
    (
        frame.origin.x.0 - (rect.left - origin.x) as f32 / scale,
        frame.origin.y.0 - (rect.top - origin.y) as f32 / scale,
    )
}

fn place(hwnd: HWND, r: RECT) {
    // SAFETY: a plain call on a window of this thread.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            None,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
        )
    };
}

/// Makes the popup window of `view`, hidden until its first frame
/// ([`paint`]), owned by its window so it stays above it.
fn open(
    surface: &Rc<Surface>,
    host: Host,
    view: &NshView,
    rect: RECT,
    scale: f32,
) -> Option<Rc<Popup>> {
    register();
    // SAFETY: the class is registered. Its data is set once it is made
    // (its creation messages need none), so a failed creation leaks none.
    let hwnd = unsafe {
        CreateWindowExW(
            // Not layered: only while it passes the pointer to another
            // process's window ([`pass_around`]).
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
            CLASS,
            w!(""),
            WS_POPUP,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            Some(host.hwnd),
            None,
            Some(crate::window::instance()),
            None,
        )
    };
    let hwnd = match hwnd {
        Ok(hwnd) => hwnd,
        Err(err) => {
            log::warn!("popup: cannot make an overlay's window: {err}");
            return None;
        }
    };
    let data = Box::new(PopupData {
        surface: Rc::downgrade(surface),
        root: host.root,
        owner: host.hwnd,
        pressed: Cell::new(false),
        last_press: Cell::new(None),
    });
    // SAFETY: the window made above, of this thread; `WM_NCDESTROY` frees
    // the box.
    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(data) as isize) };
    let composition = match Composition::new(hwnd) {
        Ok(c) => c,
        Err(err) => {
            log::warn!("popup: cannot compose an overlay's window: {err}");
            // SAFETY: the window made above, of this thread.
            let _ = unsafe { DestroyWindow(hwnd) };
            return None;
        }
    };
    follow_capture(host.hwnd, hwnd);
    OPEN.with(|o| o.set(o.get() + 1));
    Some(Rc::new(Popup {
        view: view.clone(),
        host,
        hwnd,
        composition,
        swap: RefCell::new(None),
        target_scale: Cell::new(0.0),
        rect: Cell::new(rect),
        scale: Cell::new(scale),
        drawn: Cell::new(None),
        shown: Cell::new(false),
    }))
}

/// Leaves the popup window `popup` out of screen captures, or puts it back,
/// as the top-level window of `window` is (`capture`, or what a host gave
/// its own window): the system does not do it for an owned window.
fn follow_capture(window: HWND, popup: HWND) {
    let (mut wanted, mut has) = (0, 0);
    // SAFETY: plain calls on live windows of this process, with local out
    // values.
    let followed = unsafe {
        GetWindowDisplayAffinity(GetAncestor(window, GA_ROOT), &mut wanted)
            .and_then(|()| GetWindowDisplayAffinity(popup, &mut has))
            .and_then(|()| {
                if wanted == has {
                    return Ok(());
                }
                SetWindowDisplayAffinity(popup, WINDOW_DISPLAY_AFFINITY(wanted))
            })
    };
    if let Err(e) = followed {
        log::debug!("popup: cannot follow its window's `capture`: {e}");
    }
}

/// The app took window `hwnd` out of screen captures or put it back
/// (`capture`): the popups of its overlays follow.
pub(crate) fn capture_changed(surface: &Surface, hwnd: HWND) {
    let popups = surface.popups.list.borrow().clone();
    for popup in popups.iter().filter(|p| p.host.hwnd == hwnd) {
        follow_capture(hwnd, popup.hwnd);
    }
}

fn close(popup: &Popup) {
    OPEN.with(|o| o.set(o.get().saturating_sub(1)));
    let key = popup.hwnd.0 as isize;
    SHOWN.with_borrow_mut(|s| s.retain(|(h, _)| *h != key));
    follow_cursor();
    // Its window draws it again while it is still in its tree, no longer
    // beyond it.
    popup.view.changed();
    popup.swap.borrow_mut().take();
    // SAFETY: the popup window, of this thread (gone already when its
    // owner went first: the call fails then).
    let _ = unsafe { DestroyWindow(popup.hwnd) };
}

fn register() {
    thread_local! {
        static DONE: Cell<bool> = const { Cell::new(false) };
    }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    // SAFETY: the class structure is valid for the call; the window
    // procedure lives for the program.
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(popup_proc),
            hInstance: crate::window::instance(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&class);
    }
}

unsafe extern "system" fn popup_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: the pointer `open` stored once the window was made, freed
    // only below.
    let data = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const PopupData;
    if data.is_null() {
        // SAFETY: default handling.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    if msg == WM_NCDESTROY {
        // SAFETY: frees the box `open` stored, once.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(data as *mut PopupData));
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
    }
    // SAFETY: live until `WM_NCDESTROY`, which no message handled below
    // sends to this window while `data` is used (the batches that close a
    // popup are applied from the window's own messages).
    let data = unsafe { &*data };
    let surface = data.surface.upgrade();
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => return LRESULT(1),
        // Around the overlay (its shadow, the room for motion), the window
        // under the popup takes the pointer: its title bar, its content.
        WM_NCHITTEST => {
            let at = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let takes = surface
                .as_ref()
                .is_some_and(|surface| takes_point(surface, hwnd, at));
            return LRESULT(if takes {
                HTCLIENT as isize
            } else {
                HTTRANSPARENT as isize
            });
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: paired Begin / EndPaint on this window.
            unsafe {
                BeginPaint(hwnd, &mut ps);
                let _ = EndPaint(hwnd, &ps);
            }
            return LRESULT(0);
        }
        crate::window::WM_NSH_PAINT => {
            if let Some(surface) = &surface {
                let _ = paint(surface, None);
            }
            return LRESULT(0);
        }
        // UI Automation: the overlay's views, a tree of their own under the
        // popup, as a system menu's are under its window.
        WM_GETOBJECT => {
            if let Some(surface) = &surface
                && let Some(id) = overlay_in(surface, hwnd)
                && let Some(result) = crate::access::get_object(surface, id, hwnd, wparam, lparam)
            {
                return result;
            }
        }
        _ => {}
    }
    if let Some(surface) = &surface
        && let Some(result) = crate::window::popup_message(
            surface,
            crate::window::PopupInput {
                hwnd,
                owner: data.owner,
                root: data.root,
                pressed: &data.pressed,
                last_press: &data.last_press,
            },
            msg,
            wparam,
            lparam,
        )
    {
        return result;
    }
    // SAFETY: default handling.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ex(hwnd: HWND) -> u32 {
        // SAFETY: a plain read of a window of this thread's style.
        unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 }
    }

    // A popup is layered only while it passes the pointer to another
    // process: a layered window flashed the monitor of a window presenting
    // a GPU view's frames as it opened and closed (#5979).
    #[test]
    fn a_popup_is_layered_only_while_it_passes_the_pointer_to_another_process() {
        register();
        // SAFETY: the class is registered; the window is destroyed below.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
                CLASS,
                w!(""),
                WS_POPUP,
                0,
                0,
                40,
                40,
                None,
                None,
                Some(crate::window::instance()),
                None,
            )
        }
        .expect("a popup window");
        let both = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
        assert_eq!(ex(hwnd) & both, 0);
        set_crossing(hwnd, true);
        assert_eq!(ex(hwnd) & both, both);
        let (mut alpha, mut flags) = (0u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
        // SAFETY: out values for a layered window of this thread.
        unsafe { GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)) }
            .expect("its opacity");
        assert_eq!((alpha, flags), (255, LWA_ALPHA));
        set_crossing(hwnd, false);
        assert_eq!(ex(hwnd) & both, 0);
        // Not over the popup: nothing to pass.
        assert!(!over_other_thread(
            hwnd,
            POINT {
                x: -10_000,
                y: -10_000
            }
        ));
        // SAFETY: the window made above.
        let _ = unsafe { DestroyWindow(hwnd) };
    }

    // A tall overlay entering at scale 0.96 needs its whole frame from the
    // first frame: the popup must not grow (move and redraw) as it settles
    // to 1 (#6251).
    #[test]
    fn a_scale_in_needs_the_untransformed_frame_from_the_start() {
        let overlay = NshView::new(44, nsh_core::ViewKind::View);
        let origin = POINT { x: 0, y: 0 };
        overlay.state_mut().frame = crate::geom::rect(10.0, 20.0, 240.0, 800.0);
        let settled = needed_rect(&overlay, origin, 1.0);
        let mut transform = nsh_core::Transform::IDENTITY;
        transform.push(nsh_core::TransformKind::Scale, 0.96);
        overlay.state_mut().style.transform = transform;
        let entering = needed_rect(&overlay, origin, 1.0);
        assert_eq!(
            (entering.left, entering.top, entering.right, entering.bottom),
            (settled.left, settled.top, settled.right, settled.bottom)
        );
        // Growing past the frame still counts.
        let mut transform = nsh_core::Transform::IDENTITY;
        transform.push(nsh_core::TransformKind::Scale, 1.1);
        overlay.state_mut().style.transform = transform;
        let grown = needed_rect(&overlay, origin, 1.0);
        assert!(grown.top < settled.top && grown.bottom > settled.bottom);
    }

    // A popup is a window of its own, which the system does not leave out of
    // screen captures with its owner: it follows `capture` as it opens and
    // while it shows.
    #[test]
    fn a_popup_follows_its_windows_capture() {
        let view = crate::AppView::new(None, Default::default()).unwrap();
        let surface = view.surface().clone();
        // SAFETY: shows the test host window without stealing focus so `popup::sync` opens popups.
        unsafe {
            let _ = ShowWindow(view.hwnd(), SW_SHOWNOACTIVATE);
        }
        let set = |capture: bool| {
            let mut diff = nsh_core::desktop::WindowAttributes::default();
            diff.capture = Some(capture);
            crate::shell::apply(&surface, view.hwnd(), &diff);
        };
        set(false);
        let overlay = NshView::new(45, nsh_core::ViewKind::View);
        overlay.state_mut().frame = crate::geom::rect(10.0, 10.0, 80.0, 40.0);
        overlay.state_mut().props.beyond_root = true;
        overlay.insert_before(&surface.root, None);
        sync(&surface);
        let popup = surface
            .popups
            .list
            .borrow()
            .first()
            .cloned()
            .expect("popup opened");
        let affinity = || {
            let mut value = 0u32;
            // SAFETY: a plain query on the test's own popup.
            unsafe { GetWindowDisplayAffinity(popup.hwnd, &mut value) }.unwrap();
            value
        };
        assert_eq!(affinity(), WDA_EXCLUDEFROMCAPTURE.0);
        set(true);
        assert_eq!(affinity(), WDA_NONE.0);
        set(false);
        assert_eq!(affinity(), WDA_EXCLUDEFROMCAPTURE.0);

        clear(&surface, view.hwnd());
        // SAFETY: destroys the test window owned by this thread.
        unsafe { DestroyWindow(view.hwnd()).unwrap() };
    }

    #[test]
    fn device_lost_clears_popup_state_even_while_swap_is_borrowed() {
        let view = crate::AppView::new(None, Default::default()).unwrap();
        let surface = view.surface().clone();
        // SAFETY: shows the test host window without stealing focus so `popup::sync` opens popups.
        unsafe {
            let _ = ShowWindow(view.hwnd(), SW_SHOWNOACTIVATE);
        }
        let overlay = NshView::new(42, nsh_core::ViewKind::View);
        overlay.state_mut().frame = crate::geom::rect(10.0, 10.0, 80.0, 40.0);
        overlay.state_mut().props.beyond_root = true;
        overlay.insert_before(&surface.root, None);

        sync(&surface);
        let popup = surface
            .popups
            .list
            .borrow()
            .first()
            .cloned()
            .expect("popup opened");
        popup.drawn.set(Some(Drawn {
            view: 7,
            whole: 3,
            host_origin: (0, 0),
        }));

        // Hold a mutable borrow on `popup.swap` (as `popup_frame` does during TDR)
        // and confirm `device_lost` resets state without panicking.
        {
            let _borrowed = popup.swap.borrow_mut();
            device_lost(&surface);
        }
        assert_eq!(popup.drawn.get(), None);

        clear(&surface, view.hwnd());
        // SAFETY: destroys the test window owned by this thread.
        unsafe { DestroyWindow(view.hwnd()).unwrap() };
    }

    #[test]
    fn popup_frame_device_loss_uses_host_retry_budget_and_recovers() {
        use windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED;

        let view = crate::AppView::new(None, Default::default()).unwrap();
        let surface = view.surface().clone();
        // SAFETY: shows the test host window without stealing focus so it paints.
        unsafe {
            let _ = ShowWindow(view.hwnd(), SW_SHOWNOACTIVATE);
        }
        surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, 200.0, 160.0);

        // Paint the host first so its swap chain already exists before the popup
        // opens; `fail_next_swap_create` is then consumed strictly by `popup_frame`.
        surface.invalidate();
        surface.paint();
        assert!(surface.swap.borrow().is_some());
        let main_ready_deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while surface.swap.borrow().as_ref().is_some_and(|s| !s.ready())
            && std::time::Instant::now() < main_ready_deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let overlay = NshView::new(43, nsh_core::ViewKind::View);
        overlay.state_mut().frame = crate::geom::rect(10.0, 10.0, 80.0, 40.0);
        overlay.state_mut().props.beyond_root = true;
        overlay.insert_before(&surface.root, None);
        sync(&surface);
        let popup = surface
            .popups
            .list
            .borrow()
            .first()
            .cloned()
            .expect("popup opened");
        assert!(popup.swap.borrow().is_none());

        let gen_before = crate::gfx::generation();
        crate::gfx::fail_next_swap_create(DXGI_ERROR_DEVICE_REMOVED);
        surface.paint();

        assert_ne!(crate::gfx::generation(), gen_before);
        assert!(
            surface.swap.borrow().is_none(),
            "popup device loss must tear down host swap chain"
        );
        assert!(popup.swap.borrow().is_none());
        assert_eq!(popup.drawn.get(), None);
        assert_eq!(
            surface.retry_state_for_test(),
            (1, true),
            "popup device loss must feed into host bounded retry schedule"
        );

        // Pump the scheduled retry timer and verify recovery resets the budget.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while (popup.swap.borrow().is_none() || surface.retry_state_for_test().0 != 0)
            && std::time::Instant::now() < deadline
        {
            let mut msg = MSG::default();
            // SAFETY: pumps this thread's own timer/paint messages.
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                // SAFETY: standard message dispatch on this thread.
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            popup.swap.borrow().is_some(),
            "popup swap chain must recover"
        );
        assert!(
            surface.swap.borrow().is_some(),
            "host swap chain must recover"
        );
        assert_eq!(surface.retry_state_for_test().0, 0);

        clear(&surface, view.hwnd());
        // SAFETY: destroys the test window owned by this thread.
        unsafe { DestroyWindow(view.hwnd()).unwrap() };
    }

    #[test]
    fn pointer_events_none_popup_never_takes_point() {
        let view = NshView::new(10, nsh_core::ViewKind::View);
        view.state_mut().frame = crate::geom::rect(10.0, 20.0, 100.0, 40.0);
        let origin = POINT { x: 100, y: 200 };
        let inside = POINT { x: 140, y: 230 };

        assert!(popup_takes_point(&view, origin, 1.0, inside));

        view.state_mut().props.pointer_events = nsh_core::PointerEvents::None;
        assert!(!popup_takes_point(&view, origin, 1.0, inside));
    }

    #[test]
    fn pointer_events_none_popup_nchittest_passes_through_without_forcing_layered() {
        let view = crate::AppView::new(None, Default::default()).unwrap();
        let surface = view.surface().clone();
        // SAFETY: shows the host window without stealing focus so `popup::sync` opens popups.
        unsafe {
            let _ = ShowWindow(view.hwnd(), SW_SHOWNOACTIVATE);
        }

        let overlay = NshView::new(44, nsh_core::ViewKind::View);
        overlay.state_mut().frame = crate::geom::rect(10.0, 20.0, 100.0, 40.0);
        overlay.state_mut().props.beyond_root = true;
        overlay.state_mut().props.pointer_events = nsh_core::PointerEvents::None;
        overlay.insert_before(&surface.root, None);

        sync(&surface);
        let popup = surface
            .popups
            .list
            .borrow()
            .first()
            .cloned()
            .expect("popup opened");

        // Must stay non-layered over its own window (#5984) while passing hits through.
        let both = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
        assert_eq!(ex(popup.hwnd) & both, 0);

        let origin = client_origin(view.hwnd());
        let scale = popup.scale.get();
        let screen_x = origin.x + (50.0 * scale).round() as i32;
        let screen_y = origin.y + (35.0 * scale).round() as i32;
        let lparam = LPARAM(
            ((screen_y as i16 as u16 as u32) << 16 | (screen_x as i16 as u16 as u32)) as isize,
        );

        // SAFETY: sends WM_NCHITTEST directly to the test popup owned by this thread.
        let hit_none = unsafe { SendMessageW(popup.hwnd, WM_NCHITTEST, None, Some(lparam)) };
        assert_eq!(hit_none, LRESULT(HTTRANSPARENT as isize));

        // Restoring interactivity makes WM_NCHITTEST accept hits over the frame again.
        overlay.state_mut().props.pointer_events = nsh_core::PointerEvents::Auto;
        // SAFETY: sends WM_NCHITTEST directly to the test popup owned by this thread.
        let hit_auto = unsafe { SendMessageW(popup.hwnd, WM_NCHITTEST, None, Some(lparam)) };
        assert_eq!(hit_auto, LRESULT(HTCLIENT as isize));

        // Switching back to `PointerEvents::None` immediately resumes pass-through.
        overlay.state_mut().props.pointer_events = nsh_core::PointerEvents::None;
        // SAFETY: sends WM_NCHITTEST directly to the test popup owned by this thread.
        let hit_none_again = unsafe { SendMessageW(popup.hwnd, WM_NCHITTEST, None, Some(lparam)) };
        assert_eq!(hit_none_again, LRESULT(HTTRANSPARENT as isize));

        clear(&surface, view.hwnd());
        // SAFETY: destroys the test host window owned by this thread.
        unsafe { DestroyWindow(view.hwnd()).unwrap() };
    }

    #[test]
    fn window_moved_wakes_popup_only_when_host_origin_changes_or_popup_needs_paint() {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowRect, MSG, PM_REMOVE, PeekMessageW, SWP_NOSIZE,
        };

        let view = crate::AppView::new(None, Default::default()).unwrap();
        let surface = view.surface().clone();
        // SAFETY: shows the host window without stealing focus so `popup::sync` opens popups.
        unsafe {
            let _ = ShowWindow(view.hwnd(), SW_SHOWNOACTIVATE);
        }

        let overlay = NshView::new(45, nsh_core::ViewKind::View);
        overlay.state_mut().frame = crate::geom::rect(10.0, 20.0, 100.0, 40.0);
        overlay.state_mut().props.beyond_root = true;
        overlay.insert_before(&surface.root, None);

        sync(&surface);
        let popup = surface
            .popups
            .list
            .borrow()
            .first()
            .cloned()
            .expect("popup opened");

        let drain_paint = |hwnd: HWND| -> usize {
            let mut count = 0;
            let mut msg = MSG::default();
            // SAFETY: inspects and drains queued WM_NSH_PAINT for this thread's test popup.
            while unsafe {
                PeekMessageW(
                    &mut msg,
                    Some(hwnd),
                    crate::window::WM_NSH_PAINT,
                    crate::window::WM_NSH_PAINT,
                    PM_REMOVE,
                )
            }
            .as_bool()
            {
                count += 1;
            }
            count
        };

        let initial_origin = client_origin(view.hwnd());
        popup.drawn.set(Some(Drawn {
            view: popup.view.changes(),
            whole: surface.whole_change(),
            host_origin: (initial_origin.x, initial_origin.y),
        }));
        let _ = drain_paint(popup.hwnd);

        // No host movement and no invalidation: window_moved must not wake the popup.
        window_moved(&surface);
        assert_eq!(drain_paint(popup.hwnd), 0);

        // Small host move within the popup's roomy padding: popup.rect stays unchanged,
        // but host origin shifted so window_moved must post WM_NSH_PAINT.
        let rect_before = popup.rect.get();
        let mut host_rect = RECT::default();
        // SAFETY: queries and moves this thread's test host window.
        unsafe {
            GetWindowRect(view.hwnd(), &mut host_rect).unwrap();
            SetWindowPos(
                view.hwnd(),
                None,
                host_rect.left + 5,
                host_rect.top,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
            .unwrap();
        }
        // SetWindowPos delivers WM_WINDOWPOSCHANGED -> popup::window_moved synchronously.
        let shifted_origin = client_origin(view.hwnd());
        assert_ne!(shifted_origin, initial_origin);
        assert_eq!(popup.rect.get(), rect_before);
        assert!(drain_paint(popup.hwnd) >= 1);

        // Once drawn at the shifted origin, another idle window_moved does not wake again.
        popup.drawn.set(Some(Drawn {
            view: popup.view.changes(),
            whole: surface.whole_change(),
            host_origin: (shifted_origin.x, shifted_origin.y),
        }));
        window_moved(&surface);
        assert_eq!(drain_paint(popup.hwnd), 0);

        // Large host move beyond the popup's roomy padding: follow() relocates popup.rect
        // and clears drawn, and window_moved must post WM_NSH_PAINT.
        // SAFETY: moves this thread's test host window.
        unsafe {
            SetWindowPos(
                view.hwnd(),
                None,
                host_rect.left + 205,
                host_rect.top,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
            .unwrap();
        }
        assert_ne!(popup.rect.get(), rect_before);
        assert!(popup.drawn.get().is_none());
        assert!(drain_paint(popup.hwnd) >= 1);

        clear(&surface, view.hwnd());
        // SAFETY: destroys the test host window owned by this thread.
        unsafe { DestroyWindow(view.hwnd()).unwrap() };
    }
}
