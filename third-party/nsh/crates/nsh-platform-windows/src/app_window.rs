//! The app's own windows besides its main one (`<Window>`, `window()`,
//! `Window.open`): each shows a dialog root (a `modal` node, anywhere in
//! the tree) of the same engine in a top-level window of its own instead of
//! over the main window. The engine, the JS runtime and the core stay one,
//! so the windows share the app's state.
//!
//! - **Opening** ([`open`]): the root view leaves the main window's tree and
//!   is the root of a tree of its own, whose changes ask its window to draw
//!   ([`NshView::set_invalidate`]), and which [`crate::render::window_frame`]
//!   draws whole into the window's own swap chain. A composed window stays
//!   opaque unless it requests transparency or a system backdrop. The window's
//!   kind picks its native class of window ([`crate::shell::styles`]): an
//!   owned window for dialogs, a tool window for panels, popups and
//!   overlays; a modal dialog disables its owner while it shows. It opens
//!   hidden, at its size and place (or the placement the core kept), and
//!   shows once its first frame is drawn.
//! - Its size is reported to the core as the root's
//!   (`EngineControl::set_root_size`), which lays the root out at it.
//! - Its input is the surface's: while one of its messages is handled, the
//!   surface's input picks views in its root ([`enter`],
//!   [`Surface::input_root`]).
//! - **Native content**: web views and the windows of native components
//!   inside it belong to it: a web view is composed in the window's own
//!   composition ([`compose`], made with its first web view) and parented
//!   to it, a component's window is its child, each placed where its frame
//!   drew the view. Each window exposes its own accessibility tree.
//! - **Closing**: the user's close is reported (`ClosePress`) and, with
//!   `closeOnPress`, carried out at once: the window hides and reports
//!   `Closed`, and the app removes the root, which destroys it
//!   ([`removed`]). Escape, losing the focus and the parent closing hide it
//!   the same way when its policies say so. Windows it owns are let go of
//!   first, so they stay until the app removes them too.
//! - **State**: its mode, bounds, focus and display are reported as
//!   `WindowEvent::State` on its root; a move or a resize once it settles.
//!   The area of its hidden title bar goes before it
//!   (`WindowEvent::TitleBar`): reported as soon as the window is made, so
//!   the app's first frame reserves it, and again whenever it changes.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::{Rc, Weak},
};

use nsh_core::{
    Bounds, Color, EdgeInsets, EventKind, EventPayload, NodeId, Points, ROOT_ID, Size,
    desktop::{
        Backdrop, CloseReason, DesktopCommand, OpenWindow, WindowCloseCause, WindowEvent,
        WindowKind, WindowMode, WindowPosition, WindowRequest, WindowState,
    },
    geometry::Edges,
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT},
    UI::{
        Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled},
        WindowsAndMessaging::*,
    },
};

use crate::{
    compose::Composition,
    input::KeyEvent,
    surface::Surface,
    view::{Hosted, InvalidateTarget, NshView},
};

/// The timer that shows a window whose first frame did not come in time.
const SHOW_TIMER: usize = 1;
/// How long a window waits for its first frame at most.
const SHOW_WAIT_MS: u32 = 500;
/// The timer that reports a moved or resized window once it settles.
const STATE_TIMER: usize = 2;
/// How long a window must stay put before its new bounds are reported.
const STATE_WAIT_MS: u32 = 150;

/// First-frame lifecycle of an app window.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ShowState {
    /// Waiting for its first frame; `focus` records a deferred `Focus` request.
    Waiting { focus: bool },
    /// Inside `first_show` draining queued batches before painting; prevents
    /// re-entry while keeping `Show` / `Focus` deferred until `paint` completes.
    Opening { focus: bool },
    /// First frame has been painted (or skipped because hidden/closed).
    Opened,
}

/// A window of the app's own.
pub(crate) struct AppWindow {
    /// The dialog root it shows.
    id: NodeId,
    name: String,
    hwnd: HWND,
    view: NshView,
    /// Its owner, which it stays above (and disables while it is modal).
    owner: Option<HWND>,
    modal: bool,
    /// What shows it when composed. [`background`] picks the clear color.
    composition: Option<Rc<Composition>>,
    /// The composition of its web views and composed components while it
    /// has some (each holds it): the window's own, else one over its
    /// swap chain.
    web: RefCell<Weak<Composition>>,
    /// The hosted items and the composed items (web views) its last frame
    /// drew.
    placed: RefCell<Vec<(Rc<dyn Hosted>, RECT)>>,
    composed: RefCell<Vec<Rc<dyn Hosted>>>,
    swap: RefCell<Option<crate::gfx::SwapChain>>,
    /// The scale of the swap chain's target.
    target_scale: Cell<f32>,
    /// Its client area in pixels, and its scale.
    pixels: Cell<(u32, u32)>,
    scale: Cell<f32>,
    /// The proposed client size whose frame was presented during `WM_SIZING`.
    prepared_size: Cell<Option<(u32, u32)>>,
    /// A `WM_PAINT` is asked for.
    invalid: Cell<bool>,
    /// A frame is being drawn ([`paint`]).
    painting: Cell<bool>,
    /// A release arrived while a frame was being drawn and will run once the
    /// frame exits if the window is still hidden or minimized.
    pending_release: Cell<bool>,
    /// Consecutive recoverable swap-chain/draw retry attempts for this window.
    retry_count: Cell<u8>,
    /// True while a retry (`WM_NSH_PAINT` or `RETRY_TIMER`) is armed.
    retry_armed: Cell<bool>,
    /// What changed since its last frame: the next frame draws only that.
    damage: crate::surface::Damage,
    /// It was sized and placed as the app opened it ([`place`]): until
    /// then its size is the system's default, which is reported to nobody.
    positioned: Cell<bool>,
    /// The size last reported to the core.
    reported: Cell<Option<Size<Points>>>,
    /// First-frame show gate and any deferred `Focus` request.
    show_state: Cell<ShowState>,
    /// The app hid it before its first show (`WindowRef.hide()` while its
    /// root rendered): the first show does not show it.
    hidden: Cell<bool>,
    /// A policy hid it, reported as `Closed`: it waits for the app to
    /// remove its root.
    closed: Cell<bool>,
    /// The state last reported.
    state: Cell<Option<WindowState>>,
}

impl AppWindow {
    fn is_opened(&self) -> bool {
        self.show_state.get() == ShowState::Opened
    }

    fn set_deferred_focus(&self, focus: bool) {
        let next = match self.show_state.get() {
            ShowState::Waiting { .. } => ShowState::Waiting { focus },
            ShowState::Opening { .. } => ShowState::Opening { focus },
            ShowState::Opened => ShowState::Opened,
        };
        self.show_state.set(next);
    }
}

/// The window showing dialog root `id`.
fn get(surface: &Surface, id: NodeId) -> Option<Rc<AppWindow>> {
    surface
        .windows
        .borrow()
        .iter()
        .find(|w| w.id == id)
        .cloned()
}

/// Whether dialog root `id` is shown in a window of its own.
pub(crate) fn is_window(surface: &Surface, id: NodeId) -> bool {
    surface.windows.borrow().iter().any(|w| w.id == id)
}

/// The dialog roots shown in windows of their own.
pub(crate) fn ids(surface: &Surface) -> Vec<NodeId> {
    surface.windows.borrow().iter().map(|w| w.id).collect()
}

/// The native window showing dialog root `id`.
pub(crate) fn hwnd_of(surface: &Surface, id: NodeId) -> Option<HWND> {
    get(surface, id).map(|w| w.hwnd)
}

/// The window F11 takes to full screen or back: the one the key went to
/// (the window of the surface's input root, or the main window `host` for
/// the surface's own root), if it can ([`full_screen_eligible`]). Never
/// another window: F11 in a dialog toggles neither its parent nor a
/// sibling.
pub(crate) fn full_screen_target(surface: &Surface, host: HWND) -> Option<HWND> {
    let id = surface.input_root().id();
    let hwnd = if id == ROOT_ID {
        host
    } else {
        hwnd_of(surface, id)?
    };
    full_screen_eligible(hwnd).then_some(hwnd)
}

/// Whether F11 or the menu's full screen item
/// ([`MenuRole::ToggleFullScreen`](nsh_core::desktop::MenuRole)) may take
/// `hwnd` to full screen: an enabled, shown top-level
/// window the app lets be resized and maximized (not a dialog, a panel or
/// a popup, unless the app made it maximizable, nor a window a modal one
/// disabled). One already in full screen and still shown may always go
/// back.
pub(crate) fn full_screen_eligible(hwnd: HWND) -> bool {
    // SAFETY: plain queries; a window that is gone is neither.
    let shown = unsafe {
        IsWindowEnabled(hwnd).as_bool()
            && IsWindowVisible(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
    };
    if !shown {
        return false;
    }
    if crate::window::is_full_screen(hwnd) {
        return true;
    }
    crate::window_state::top_level(hwnd)
        && crate::window::shell(hwnd).is_none_or(|shell| {
            let attrs = shell.attrs();
            attrs.resizable && attrs.maximizable && attrs.focusable
        })
}

/// Every native window the app currently has open on `surface`.
pub(crate) fn hwnds(surface: &Surface) -> Vec<HWND> {
    surface.windows.borrow().iter().map(|w| w.hwnd).collect()
}

/// Whether the named app window is currently visible (or waiting to show on its
/// first frame without having been hidden).
pub(crate) fn is_visible(surface: &Surface, name: &str) -> bool {
    surface.windows.borrow().iter().any(|w| {
        if w.name != name || w.hidden.get() || w.closed.get() {
            return false;
        }
        if !w.is_opened() {
            return true;
        }
        // SAFETY: `w.hwnd` is an open app window owned by `surface`.
        unsafe { IsWindowVisible(w.hwnd).as_bool() }
    })
}

/// The app window with the keyboard focus (the host is not one): what test
/// steps act on, and what owns a module's system UI
/// ([`crate::presenting_window`]).
pub(crate) fn focused_hwnd(surface: &Surface) -> Option<HWND> {
    surface
        .windows
        .borrow()
        .iter()
        .find(|w| w.state.get().is_some_and(|state| state.focused))
        .map(|w| w.hwnd)
}

/// The window a dialog the app raised without naming a window
/// (`AlertDialog.show`) shows over: the app window with the keyboard
/// focus, else the oldest one; `ROOT_ID` when the app has none (a dialog
/// of the host itself).
pub(crate) fn dialog_window(surface: &Surface) -> NodeId {
    let windows = surface.windows.borrow();
    windows
        .iter()
        .find(|w| w.state.get().is_some_and(|state| state.focused))
        .or_else(|| windows.first())
        .map_or(ROOT_ID, |w| w.id)
}

/// Candidate window state used to pick which window a notification press
/// activates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ActivationCandidate {
    hwnd: HWND,
    visible: bool,
    enabled: bool,
    focusable: bool,
    minimized: bool,
}

fn select_activation_target(
    candidates: impl IntoIterator<Item = ActivationCandidate>,
    foreground: HWND,
) -> Option<HWND> {
    candidates
        .into_iter()
        .filter(|c| c.visible && c.enabled && c.focusable)
        .min_by_key(|c| (c.hwnd != foreground, c.minimized))
        .map(|c| c.hwnd)
}

/// The focused window, else the oldest shown and focusable window (preferring
/// unminimized windows before minimized ones), with the embedding host as a
/// fallback.
pub(crate) fn activation_target(surface: &Surface, host: HWND) -> Option<HWND> {
    activation_target_excluding(surface, host, None)
}

/// Like [`activation_target`], excluding `skip` (a window that is hiding or
/// being destroyed).
pub(crate) fn activation_target_except(surface: &Surface, host: HWND, skip: HWND) -> Option<HWND> {
    activation_target_excluding(surface, host, Some(skip))
}

fn activation_target_excluding(surface: &Surface, host: HWND, skip: Option<HWND>) -> Option<HWND> {
    let foreground = crate::window::foreground();
    let windows = surface.windows.borrow();
    let candidates = windows
        .iter()
        .map(|w| w.hwnd)
        .chain([host])
        .filter(|&hwnd| skip != Some(hwnd))
        .map(|hwnd| {
            // SAFETY: plain queries; a missing window is not visible.
            let (visible, enabled, minimized) = unsafe {
                (
                    IsWindowVisible(hwnd).as_bool(),
                    IsWindowEnabled(hwnd).as_bool(),
                    IsIconic(hwnd).as_bool(),
                )
            };
            ActivationCandidate {
                hwnd,
                visible,
                enabled,
                focusable: crate::window::shell(hwnd).is_none_or(|s| s.attrs().focusable),
                minimized,
            }
        });
    select_activation_target(candidates, foreground)
}

/// The root view of the window showing dialog root `id`: what its
/// overlays and the dialogs presented in it are inserted into.
pub(crate) fn root_view(surface: &Surface, id: NodeId) -> Option<NshView> {
    get(surface, id).map(|w| w.view.clone())
}

/// The root views of all open secondary windows of `surface`.
pub(crate) fn roots(surface: &Surface) -> Vec<NshView> {
    surface
        .windows
        .borrow()
        .iter()
        .map(|w| w.view.clone())
        .collect()
}

/// Whether `view` is in `surface`'s root window (not a window of the
/// app's own).
pub(crate) fn is_root_window(surface: &Surface, view: &NshView) -> bool {
    window_of(surface, view) == ROOT_ID
}

/// The window `view` shows in: the dialog root of the window of the app's
/// own its tree is in, else `ROOT_ID` (the main window's tree, or none).
pub(crate) fn window_of(surface: &Surface, view: &NshView) -> NodeId {
    let mut top = view.clone();
    while let Some(p) = top.parent_view() {
        top = p;
    }
    if top != surface.root && is_window(surface, top.id()) {
        top.id()
    } else {
        ROOT_ID
    }
}

/// The native window `view` shows in and its scale (the main window's when
/// it is in none of the app's own).
pub(crate) fn window_showing(surface: &Surface, view: &NshView) -> (HWND, f32) {
    match window_of(surface, view) {
        ROOT_ID => (surface.display_hwnd(), surface.scale()),
        id => get(surface, id).map_or_else(
            || (surface.display_hwnd(), surface.scale()),
            |w| (w.hwnd, w.scale.get()),
        ),
    }
}

/// The scale of the window `view` shows in, or `None` when its root view's
/// state is currently borrowed (for example during a nested message loop).
/// Kept separate from [`window_showing`] because `gpu_view::sync` cannot borrow
/// view state unconditionally while walking parent views.
pub(crate) fn try_scale_showing(surface: &Surface, view: &NshView) -> Option<f32> {
    let mut top = view.clone();
    while let Some(p) = top.parent_view() {
        top = p;
    }
    if top == surface.root {
        return Some(surface.scale());
    }
    let id = top.try_state()?.id;
    Some(get(surface, id).map_or_else(|| surface.scale(), |w| w.scale.get()))
}

/// The native window `view` shows in (the main window's when it is in
/// none of the app's own).
pub(crate) fn hwnd_showing(surface: &Surface, view: &NshView) -> HWND {
    window_showing(surface, view).0
}

/// The composition the web views and composed components of the window
/// showing dialog root `id` are in, and its native window: made with the
/// first of them.
pub(crate) fn compose(
    surface: &Surface,
    id: NodeId,
) -> windows::core::Result<(HWND, Rc<Composition>)> {
    let Some(window) = get(surface, id) else {
        return Err(windows::core::Error::from_hresult(
            windows::Win32::Foundation::E_HANDLE,
        ));
    };
    if let Some(c) = window.composition.clone() {
        *window.web.borrow_mut() = Rc::downgrade(&c);
        return Ok((window.hwnd, c));
    }
    if let Some(c) = window.web.borrow().upgrade() {
        return Ok((window.hwnd, c));
    }
    let c = Composition::new(window.hwnd)?;
    *window.web.borrow_mut() = Rc::downgrade(&c);
    invalidate(&window);
    Ok((window.hwnd, c))
}

/// The native window of window `id` (`ROOT_ID`: the main one).
fn window_hwnd(surface: &Surface, id: NodeId) -> Option<HWND> {
    if id == ROOT_ID {
        let hwnd = surface.hwnd();
        return crate::window_state::top_level(hwnd).then_some(hwnd);
    }
    hwnd_of(surface, id)
}

fn report(surface: &Surface, id: NodeId, event: WindowEvent) {
    surface.event(id, EventKind::Window, EventPayload::Window(Box::new(event)));
}

/// A desktop command addressed to dialog root `id`.
pub(crate) fn command(
    surface: &Rc<Surface>,
    id: NodeId,
    view: Option<&NshView>,
    command: &DesktopCommand,
) {
    if let DesktopCommand::OpenWindow(open_window) = command {
        let Some(view) = view else {
            return log::warn!("window: no view {id}");
        };
        return open(surface, view, open_window);
    }
    let Some(window) = get(surface, id) else {
        return log::debug!("window: no window for {id}");
    };
    let hwnd = window.hwnd;
    if let DesktopCommand::Request(request) = command
        && window.is_opened()
        && deferred(surface, id, hwnd, request)
    {
        return;
    }
    match command {
        DesktopCommand::SetAttributes(diff) => crate::shell::apply(surface, hwnd, diff),
        DesktopCommand::Request(request) => match request {
            // The app closes its windows by removing their roots; a close
            // asked for anyway is carried out as the user's.
            WindowRequest::Close => closed(surface, id, WindowCloseCause::ClosePress),
            WindowRequest::Hide => {
                // Asked before its first show: it opens hidden.
                window.hidden.set(true);
                window.set_deferred_focus(false);
                release_owner(surface, &window);
                // SAFETY: a plain call on the window, alive while listed.
                let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
            }
            // It shows with its first frame, and takes the keyboard then.
            WindowRequest::Show | WindowRequest::Focus if !window.is_opened() => {
                window.closed.set(false);
                window.hidden.set(false);
                hold_owner(surface, &window);
                if matches!(request, WindowRequest::Focus) {
                    window.set_deferred_focus(true);
                }
            }
            WindowRequest::Show | WindowRequest::Focus => {
                window.closed.set(false);
                window.hidden.set(false);
                hold_owner(surface, &window);
                // Hiding it dropped its swap chain: the frame it shows with
                // is drawn first, as [`first_show`] does. Drawn once DWM
                // composites it, it would show empty meanwhile (#7442).
                // SAFETY: a plain query on the window, alive while listed.
                if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
                    paint(surface, &window);
                }
                crate::shell::request(hwnd, request);
            }
            request => {
                if let WindowRequest::SetBounds(frame) = request {
                    prepare_growth(surface, &window, frame);
                }
                crate::shell::request(hwnd, request);
            }
        },
        // A context menu belongs to this window: it is owned by its HWND,
        // and points are converted with its client origin.
        DesktopCommand::PopupMenu { items, at } => crate::chrome::popup(
            surface,
            hwnd,
            surface
                .chrome
                .app_popup(items.clone(), at.map(|p| (p.x.0, p.y.0))),
        ),
        DesktopCommand::ClosePopupMenu => crate::chrome::close_app_popup(surface),
        // The application menu, the tray and shortcuts are the host's.
        _ => {}
    }
}

/// Requests of windows that wait for the end of the drain that brought them.
#[derive(Default)]
pub(crate) struct Requests {
    queue: RefCell<VecDeque<(NodeId, WindowRequest)>>,
    running: Cell<bool>,
}

impl Requests {
    pub(crate) fn any(&self) -> bool {
        !self.queue.borrow().is_empty()
    }

    pub(crate) fn clear(&self) {
        self.queue.borrow_mut().clear();
    }
}

/// Whether `request` was put off until the drain is over ([`run_requests`]).
/// Maximizing a window on screen waits for its layout at the new size
/// ([`prepare_maximized`]), which nothing can do inside a drain
/// ([`Surface::await_layout`]). What is asked of any window after that, or
/// while it maximizes, is put off too: requests run in order (the last one
/// focused has the focus), and none inside another.
pub(crate) fn deferred(surface: &Surface, id: NodeId, hwnd: HWND, request: &WindowRequest) -> bool {
    let requests = &surface.window_requests;
    let maximizes = match request {
        WindowRequest::SetMode(mode) => *mode == WindowMode::Maximized,
        WindowRequest::SetPlacement(placement) => placement.mode == WindowMode::Maximized,
        _ => false,
    };
    let defer = surface.is_draining()
        && (requests.running.get()
            || requests.any()
            || (maximizes && id != ROOT_ID && crate::window::is_paintable(hwnd)));
    if defer {
        let entry = (id, request.clone());
        requests.queue.borrow_mut().push_back(entry);
    }
    defer
}

/// Runs the requests put off during the drain, in order ([`deferred`]).
pub(crate) fn run_requests(surface: &Rc<Surface>) {
    let requests = &surface.window_requests;
    if requests.running.replace(true) {
        return;
    }
    loop {
        let next = requests.queue.borrow_mut().pop_front();
        let Some((id, request)) = next else {
            break;
        };
        let request = DesktopCommand::Request(request);
        if id == ROOT_ID {
            crate::chrome::command(surface, &request);
        } else {
            command(surface, id, None, &request);
        }
    }
    requests.running.set(false);
}

/// Shows dialog root `view` in a new window.
fn open(surface: &Rc<Surface>, view: &NshView, open: &OpenWindow) {
    let id = view.id();
    // Do not create an HWND if the dialog root was already detached earlier
    // in the batch (for example when `<Window open={...}>` opens and closes in
    // the same commit).
    if is_window(surface, id) || view.parent_view().is_none() {
        return;
    }
    let options = &open.options;
    // Presented over the main window by its insertion, earlier in the
    // batch: it leaves the main window's modals and tree.
    crate::navigation::release(surface, view);
    let mut attributes = options.attributes.clone();
    if attributes.title.is_none() {
        attributes.title = Some(main_title(surface));
    }
    let resolved = {
        let mut attrs = crate::shell::Attrs::of_kind(options.kind);
        attrs.merge(&attributes);
        attrs
    };
    let owner = open.parent.and_then(|parent| window_hwnd(surface, parent));
    // Match the host in `run_app` for normal windows. NVIDIA Overlay can
    // mistake an animated HWND swap chain for a game. A composed window
    // uses premultiplied alpha even when `background` clears it opaque.
    let compose_normal = options.kind == WindowKind::Normal
        && crate::shell::system_backdrop(Backdrop::Window) != Backdrop::None;
    let composed = compose_normal
        || resolved.transparent
        || crate::shell::system_backdrop(resolved.backdrop) != Backdrop::None
        || resolved.click_through
        || resolved.box_none;
    let hwnd = match crate::window::create_app_window(
        surface,
        id,
        options.kind,
        &attributes,
        owner,
        composed,
    ) {
        Ok(hwnd) => hwnd,
        Err(err) => return log::error!("window: cannot create a window: {err}"),
    };
    if let Some(observer) = surface
        .window_modifiers
        .get()
        .filter(|watch| watch.id == options.id)
    {
        crate::window::observe_modifiers(hwnd, observer.clone());
    }
    let composition = if composed {
        match crate::compose::Composition::new(hwnd) {
            Ok(c) => Some(c),
            Err(err) => {
                log::warn!("window: no composition, the window is opaque: {err}");
                None
            }
        }
    } else {
        None
    };
    let window = Rc::new(AppWindow {
        id,
        name: options.id.clone(),
        hwnd,
        view: view.clone(),
        owner,
        modal: options.modal && owner.is_some(),
        composition,
        web: RefCell::default(),
        placed: RefCell::default(),
        composed: RefCell::default(),
        swap: RefCell::new(None),
        target_scale: Cell::new(0.0),
        pixels: Cell::new((0, 0)),
        scale: Cell::new(surface.scale()),
        prepared_size: Cell::new(None),
        invalid: Cell::new(false),
        painting: Cell::new(false),
        pending_release: Cell::new(false),
        retry_count: Cell::new(0),
        retry_armed: Cell::new(false),
        damage: crate::surface::Damage::new_full(id),
        positioned: Cell::new(false),
        reported: Cell::new(None),
        show_state: Cell::new(ShowState::Waiting { focus: false }),
        closed: Cell::new(false),
        hidden: Cell::new(false),
        state: Cell::new(None),
    });
    let weak = Rc::downgrade(&window);
    view.set_invalidate(Rc::new(move |target| {
        if let Some(window) = weak.upgrade() {
            match target {
                InvalidateTarget::All => invalidate(&window),
                InvalidateTarget::View(view) => invalidate_view(&window, view),
                InvalidateTarget::ViewRect(view, rect) => invalidate_view_rect(&window, view, rect),
                InvalidateTarget::DetachedRect(rect) => invalidate_detached_rect(&window, rect),
            }
        }
    }));
    surface.windows.borrow_mut().push(window.clone());
    crate::navigation::window_opened(surface, id);
    crate::file_drop::window_opened(surface, id, hwnd);
    crate::shell::sync(surface, hwnd, None, resolved);
    place(&window, open);
    window.positioned.set(true);
    hold_owner(surface, &window);
    resized(surface, &window);
    // Shown once the engine has laid out and drawn what it shows: after
    // the batches of the size just reported ([`first_show`]), or after a
    // while if they do not come.
    let target = hwnd.0 as isize;
    surface.control(|c| {
        c.flush(move |_| {
            // SAFETY: posting by handle; a window gone meanwhile ignores it.
            let _ = unsafe {
                PostMessageW(
                    Some(HWND(target as *mut _)),
                    crate::window::WM_NSH_SHOW,
                    WPARAM(0),
                    LPARAM(0),
                )
            };
        })
    });
    // SAFETY: a timer on the window just made.
    unsafe { SetTimer(Some(hwnd), SHOW_TIMER, SHOW_WAIT_MS, None) };
}

/// Sizes and places a window opening: the placement the core kept, else
/// its default size (its content's), position and display; the mode it
/// opens in waits until it shows.
fn place(window: &AppWindow, open: &OpenWindow) {
    let hwnd = window.hwnd;
    let options = &open.options;
    if let Some(placement) = open.placement {
        crate::window_state::set_placement(hwnd, placement);
        return;
    }
    if let Some(mode) = options.default_mode {
        crate::window_state::set_mode(hwnd, mode);
    }
    let content = options
        .default_size
        .filter(|s| s.width.0 >= 1.0 && s.height.0 >= 1.0)
        .unwrap_or(Size::new(Points(480.0), Points(360.0)));
    let position = options.default_position.or_else(|| {
        // Dialogs open over their parent, as the system's do.
        (options.kind == WindowKind::Dialog && window.owner.is_some())
            .then_some(WindowPosition::ParentCenter)
    });
    let (origin, center_on) = match position {
        Some(WindowPosition::At(at)) => (Some(at), None),
        Some(WindowPosition::ParentCenter) => {
            (None, window.owner.and_then(crate::window_state::bounds_of))
        }
        Some(WindowPosition::Center) => (None, None),
        None if options.display.is_some() => (None, None),
        // Where the system places it, unless that leaves it outside the
        // work area (a default size larger than a small or scaled display).
        None => {
            crate::window_state::size_content(hwnd, content);
            crate::window_state::open_in_work_area(hwnd, content);
            return;
        }
    };
    crate::window_state::open_at(hwnd, content, origin, center_on, options.display);
}

/// A modal window takes the input from its owner while it shows, leaving
/// an owner disabled independently outside NSH untouched on release.
fn hold_owner(surface: &Surface, window: &AppWindow) {
    let (Some(owner), true) = (window.owner, window.modal) else {
        return;
    };
    let already_held = surface.windows.borrow().iter().any(|other| {
        other.hwnd != window.hwnd
            && !other.closed.get()
            && !other.hidden.get()
            && crate::window::shell(other.hwnd)
                .is_some_and(|s| s.disabled_owner.get() == Some(owner))
    });
    // SAFETY: plain enabled-state query on a live owner window.
    let was_enabled = unsafe { IsWindowEnabled(owner).as_bool() };
    if let Some(shell) = crate::window::shell(window.hwnd)
        && (already_held || was_enabled)
        && shell.disabled_owner.replace(Some(owner)).is_none()
        && !already_held
    {
        // SAFETY: a plain call on a live window.
        let _ = unsafe { EnableWindow(owner, false) };
    }
}

/// A modal window gives its owner the input back (before it hides, so
/// that the system activates the owner), unless another live modal still
/// holds that owner.
fn release_owner(surface: &Surface, window: &AppWindow) {
    let Some(shell) = crate::window::shell(window.hwnd) else {
        return;
    };
    let Some(owner) = shell.disabled_owner.take() else {
        return;
    };
    let still_held = surface.windows.borrow().iter().any(|other| {
        other.hwnd != window.hwnd
            && !other.closed.get()
            && !other.hidden.get()
            && crate::window::shell(other.hwnd)
                .is_some_and(|s| s.disabled_owner.get() == Some(owner))
    });
    if !still_held {
        // SAFETY: a plain call; a window gone meanwhile ignores it.
        let _ = unsafe { EnableWindow(owner, true) };
    }
}

/// The first frame was drawn (or did not come in time): the window shows,
/// in the mode it opens in.
fn first_show(surface: &Rc<Surface>, window: &Rc<AppWindow>) {
    // SAFETY: the timer of this window, if it runs.
    let _ = unsafe { KillTimer(Some(window.hwnd), SHOW_TIMER) };
    let ShowState::Waiting { focus } = window.show_state.get() else {
        return;
    };
    if window.closed.get() {
        window.show_state.set(ShowState::Opened);
        return;
    }
    window.show_state.set(ShowState::Opening { focus });
    if window.hidden.get() {
        window.show_state.set(ShowState::Opened);
        // It opened hidden: the app reads that it is not visible.
        report_now(surface, window);
        return;
    }
    // What the engine sent so far, then recheck whether draining hid, closed,
    // or destroyed this window before painting or showing it.
    surface.drain();
    if window.closed.get()
        || !get(surface, window.id).is_some_and(|current| Rc::ptr_eq(&current, window))
        // SAFETY: plain validity query.
        || !unsafe { IsWindow(Some(window.hwnd)).as_bool() }
    {
        window.show_state.set(ShowState::Opened);
        return;
    }
    if window.hidden.get() {
        window.show_state.set(ShowState::Opened);
        report_now(surface, window);
        return;
    }
    paint(surface, window);
    let focus = matches!(
        window.show_state.replace(ShowState::Opened),
        ShowState::Opening { focus: true }
    );
    if window.closed.get()
        || !get(surface, window.id).is_some_and(|current| Rc::ptr_eq(&current, window))
        // SAFETY: plain validity query.
        || !unsafe { IsWindow(Some(window.hwnd)).as_bool() }
    {
        return;
    }
    if window.hidden.get() {
        report_now(surface, window);
        return;
    }
    crate::window::show(window.hwnd);
    if focus {
        crate::shell::request(window.hwnd, &WindowRequest::Focus);
    }
    report_now(surface, window);
}

/// The main window's title (the app's name).
fn main_title(surface: &Surface) -> String {
    let mut text = [0u16; 256];
    // SAFETY: a plain call into a local buffer; 0 for no title.
    let n = unsafe { GetWindowTextW(surface.hwnd(), &mut text) };
    String::from_utf16_lossy(&text[..n.max(0) as usize])
}

/// Asks for the whole of `window` to be drawn again (once, however often
/// asked before it is).
fn invalidate(window: &AppWindow) {
    window.damage.whole();
    request_paint(window);
}

/// The last portal can take a full-window overlay swap chain with it,
/// including siblings outside the removed view's damage rectangle.
pub(crate) fn invalidate_owner(surface: &Surface, owner: HWND) {
    if owner == surface.display_hwnd() {
        surface.invalidate_main();
    } else if let Some(window) = surface.windows.borrow().iter().find(|w| w.hwnd == owner) {
        invalidate(window);
    }
}

/// Asks for `view` and its subtree in `window` to be drawn again.
fn invalidate_view(window: &AppWindow, view: &NshView) {
    window.damage.view(view);
    request_paint(window);
}

/// Asks for `rect` of `view` in `window` to be drawn again.
fn invalidate_view_rect(window: &AppWindow, view: &NshView, rect: Bounds<Points>) {
    window.damage.view_rect(view, rect);
    request_paint(window);
}

/// Records the previously painted rectangle of a detached subtree in `window`
/// and schedules a repaint.
fn invalidate_detached_rect(window: &AppWindow, rect: crate::view::WindowRect) {
    window.damage.invalidate_detached_rect(rect);
    request_paint(window);
}

/// Asks for `area` (DIPs) of the window of the app's own `hwnd` to be drawn
/// again: what is drawn there besides its views (its caption buttons).
/// False when `hwnd` is not one.
pub(crate) fn invalidate_area(
    surface: &Surface,
    hwnd: HWND,
    area: crate::view::WindowRect,
) -> bool {
    let Ok(windows) = surface.windows.try_borrow() else {
        return false;
    };
    let Some(window) = windows.iter().find(|w| w.hwnd == hwnd) else {
        return false;
    };
    window.damage.area(area);
    request_paint(window);
    true
}

/// Asks for a `WM_PAINT` of `window`, which draws what changed.
fn request_paint(window: &AppWindow) {
    if !crate::window::is_paintable(window.hwnd) {
        return;
    }
    crate::surface::refill_retry_budget(&window.retry_count, &window.retry_armed);
    request_paint_keep_budget(window);
}

fn request_paint_keep_budget(window: &AppWindow) {
    if !crate::window::is_paintable(window.hwnd) {
        return;
    }
    if !window.invalid.replace(true) {
        crate::window::invalidate(window.hwnd);
    }
}

/// True when any app window of `surface` is visible and not minimized.
pub(crate) fn any_paintable(surface: &Surface) -> bool {
    surface
        .windows
        .try_borrow()
        .is_ok_and(|windows| windows.iter().any(|w| crate::window::is_paintable(w.hwnd)))
}

/// True when any app window of `surface` is currently mid-frame.
pub(crate) fn any_painting(surface: &Surface) -> bool {
    surface
        .windows
        .try_borrow()
        .is_ok_and(|windows| windows.iter().any(|w| w.painting.get()))
}

/// Releases swap chains of opened app windows that are currently hidden or
/// minimized, and schedules a repaint for opened paintable windows whose swap
/// chain was dropped while hidden.
pub(crate) fn sync_visibility(surface: &Surface) {
    let Ok(windows) = surface.windows.try_borrow() else {
        return;
    };
    let mut to_release = Vec::new();
    let mut to_invalidate = Vec::new();
    for w in windows.iter() {
        if !w.is_opened() {
            continue;
        }
        let paintable = crate::window::is_paintable(w.hwnd);
        let may_have_swap = w.painting.get()
            || w.retry_armed.get()
            || w.swap.try_borrow().map_or(true, |s| s.is_some());
        let has_composed = !w.closed.get() && w.composed.try_borrow().is_ok_and(|c| !c.is_empty());
        if !paintable && (may_have_swap || has_composed) {
            to_release.push(w.clone());
        } else if paintable && !may_have_swap {
            to_invalidate.push(w.clone());
        }
    }
    drop(windows);
    for window in to_release {
        release_surface(&window);
    }
    for window in to_invalidate {
        invalidate(&window);
    }
}

/// Drops `window`'s swap chain and detaches its composition surfaces while it
/// is hidden or minimized. Defers transactionally when a frame currently owns
/// the swap chain.
fn release_surface(window: &AppWindow) {
    if window.painting.get() {
        window.pending_release.set(true);
        return;
    }
    let Ok(mut swap) = window.swap.try_borrow_mut() else {
        window.pending_release.set(true);
        return;
    };
    swap.take();
    drop(swap);
    let web = window.web.borrow().upgrade();
    if let Some(c) = window.composition.as_ref() {
        c.release_surfaces();
    }
    if let Some(web) = web.as_ref() {
        web.release_surfaces();
    }
    crate::surface::cancel_retry(window.hwnd, &window.retry_count, &window.retry_armed);
    crate::render::clear_subtree_motion_caches(&window.view);
    window.prepared_size.set(None);
    window.damage.whole();
    window.invalid.set(false);
    // Notify composed items (native components, web views) last, after the
    // window's own surfaces and flags are torn down, so a re-entrant show
    // from `placed(None)` cannot have its new surfaces detached behind it.
    // Closing a window does not call `placed(None)` (`NativeComponent::placed`).
    if !window.closed.get() {
        crate::surface::composed_placed(
            window.hwnd,
            &window.composed,
            web.as_deref(),
            Vec::new(),
            &[],
        );
    }
}

/// Drops swap chains and compositions for secondary app windows after a device
/// loss and invalidates every paintable window other than `origin_hwnd` (whose
/// active frame schedules its own bounded retry).
pub(crate) fn device_lost(surface: &Surface, origin_hwnd: Option<HWND>) {
    let windows: Vec<Rc<AppWindow>> = surface
        .windows
        .try_borrow()
        .map(|w| w.clone())
        .unwrap_or_default();
    for window in windows {
        if let Ok(mut swap) = window.swap.try_borrow_mut() {
            *swap = None;
        }
        if let Some(c) = window.composition.as_ref() {
            c.device_lost();
        }
        if let Some(web) = window.web.borrow().upgrade() {
            web.device_lost();
        }
        if origin_hwnd == Some(window.hwnd) || crate::surface::retry_exhausted(&window.retry_count)
        {
            // The window that failed retries on its own schedule; one out of
            // retry budget is drawn whole with the next real damage only.
            window.damage.whole();
        } else {
            window.damage.whole();
            request_paint_keep_budget(&window);
        }
    }
}

/// Asks for every window of the app's own to be drawn again (the theme
/// changed, the device was lost, ...).
pub(crate) fn invalidate_all(surface: &Surface) {
    let Ok(windows) = surface.windows.try_borrow() else {
        return;
    };
    for window in windows.iter() {
        invalidate(window);
    }
}

/// The app's appearance changed: the windows' frames follow it.
pub(crate) fn appearance_changed(surface: &Surface) {
    let Ok(windows) = surface.windows.try_borrow() else {
        return;
    };
    for window in windows.iter() {
        crate::shell::set_color_scheme(
            surface,
            window.hwnd,
            nsh_core::platform::Appearance::System,
        );
        invalidate(window);
    }
}

/// The color behind the views of the window showing root `id`: none where
/// the window is see-through (the desktop or its backdrop shows), else the
/// default theme's background in the window's scheme.
pub(crate) fn background(surface: &Surface, id: NodeId) -> Color {
    let Some(window) = get(surface, id) else {
        return crate::system::window_background(surface);
    };
    let attrs = crate::window::shell(window.hwnd).map(|s| s.attrs());
    let clear = window.composition.is_some()
        && attrs.is_some_and(|a| {
            a.transparent || crate::shell::system_backdrop(a.backdrop) != Backdrop::None
        });
    if clear {
        Color::TRANSPARENT
    } else if let fill = window.view.state().background()
        && fill.0 & 0xff == 0xff
    {
        fill
    } else if crate::shell::dark(surface, window.hwnd) {
        Color(0x0a0a_0aff)
    } else {
        Color(0xffff_ffff)
    }
}

/// Fills the redirection surface of window `hwnd` (root `id`) with its
/// background, unless it is see-through.
fn fill_background(surface: &Surface, id: NodeId, hwnd: HWND) {
    let color = background(surface, id);
    if color.0 & 0xff != 0 {
        crate::window::fill(hwnd, color);
    }
}

/// The window's client area was resized or moved to another scale: the
/// root view takes its size, which the core lays the root out at.
fn resized(surface: &Rc<Surface>, window: &AppWindow) {
    resize_to(surface, window, client_pixels(window.hwnd));
}

fn client_pixels(hwnd: HWND) -> (u32, u32) {
    let mut rect = RECT::default();
    // SAFETY: plain call with a local out value.
    let _ = unsafe { GetClientRect(hwnd, &mut rect) };
    rect_pixels(rect)
}

fn rect_pixels(rect: RECT) -> (u32, u32) {
    (
        (rect.right - rect.left).max(0) as u32,
        (rect.bottom - rect.top).max(0) as u32,
    )
}

fn resize_to(surface: &Rc<Surface>, window: &AppWindow, pixels: (u32, u32)) {
    // Made at the system's default size (`CW_USEDEFAULT`, most of the
    // screen), which its styles report before it is placed: the app would
    // lay itself out for a window nobody sees.
    if !window.positioned.get() {
        return;
    }
    // Minimized: the root keeps its size and scale, which the restore's
    // `WM_SIZE` brings up to date before it draws.
    if crate::window::is_minimized(window.hwnd) {
        return;
    }
    let scale = crate::window::dpi(window.hwnd) as f32 / 96.0;
    window.pixels.set(pixels);
    if pixels.0 == 0 || pixels.1 == 0 {
        return;
    }
    let scale_changed = (window.scale.replace(scale) - scale).abs() > f32::EPSILON;
    let size = Size::new(
        Points(pixels.0 as f32 / scale),
        Points(pixels.1 as f32 / scale),
    );
    let frame = Bounds::new(Default::default(), size);
    if std::mem::replace(&mut window.view.state_mut().frame, frame) != frame {
        window.view.moved();
    }
    if scale_changed {
        crate::shader::scale_changed(&window.view);
        crate::gpu_view::scale_changed(surface);
        surface.scale_changed_in(&window.view, scale);
    }
    let resized = window.reported.replace(Some(size)) != Some(size);
    if resized {
        surface.control(|c| c.set_root_size(window.id, size, EdgeInsets::default()));
    }
    surface.window_environment();
    if resized {
        // Drawn at the new size rather than the last layout clipped or
        // short of the edge, as the main window's.
        surface.await_layout(window.id, size);
        // The dialogs presented in it follow its size.
        crate::navigation::surface_resized(surface, size.width.0, size.height.0);
        crate::system::window_resized(surface, window.id, size.width.0, size.height.0);
    }
    invalidate(window);
}

/// Prepare the newly exposed pixels before the window bounds grow.
pub(crate) fn prepare_resize(surface: &Rc<Surface>, id: NodeId, mut rect: RECT, frameless: bool) {
    let Some(window) = get(surface, id) else {
        return;
    };
    if !window.is_opened() {
        return;
    }
    let hwnd = window.hwnd;
    // SAFETY: querying the mode of a live window.
    if unsafe { IsZoomed(hwnd) }.as_bool() || crate::window::is_full_screen(hwnd) {
        return;
    }
    if !frameless {
        // WM_SIZING proposes the outer rectangle. Match the client size
        // that WM_SIZE will report for the window's current frame.
        let (left, top, right, bottom) = crate::window::frame_extents(hwnd);
        rect.left += left;
        rect.top += top;
        rect.right -= right;
        rect.bottom -= bottom;
    }
    prepare(surface, &window, rect_pixels(rect));
}

/// Presents a frame of a window that is about to maximize, before it grows:
/// `pos` is the frame it is given (`WM_WINDOWPOSCHANGING`, which every way to
/// maximize sends). Its style says maximized by then.
pub(crate) fn prepare_maximized(surface: &Rc<Surface>, id: NodeId, pos: &WINDOWPOS) {
    if pos.flags.contains(SWP_NOSIZE) {
        return;
    }
    let Some(window) = get(surface, id) else {
        return;
    };
    let hwnd = window.hwnd;
    // SAFETY: querying the mode of a live window.
    if !unsafe { IsZoomed(hwnd) }.as_bool()
        || !window.is_opened()
        || !crate::window::is_paintable(hwnd)
        || crate::window::is_full_screen(hwnd)
        // Composed (web view) windows place their own content.
        || window.web.borrow().upgrade().is_some()
    {
        return;
    }
    // The client area the window itself will answer for that frame.
    let mut params = NCCALCSIZE_PARAMS::default();
    params.rgrc[0] = RECT {
        left: pos.x,
        top: pos.y,
        right: pos.x + pos.cx,
        bottom: pos.y + pos.cy,
    };
    // SAFETY: a synchronous message to this thread's window, whose parameters
    // outlive it.
    unsafe {
        SendMessageW(
            hwnd,
            WM_NCCALCSIZE,
            Some(WPARAM(1)),
            Some(LPARAM(&raw mut params as isize)),
        );
    }
    let pixels = rect_pixels(params.rgrc[0]);
    if !grows(&window, pixels) {
        return;
    }
    // Before its size, so that the frame shows what the app draws in this
    // mode. The window's new place follows with its `WM_SIZE`.
    report_now(surface, &window);
    prepare(surface, &window, pixels);
}

/// Whether the client size `pixels` leaves no part of `window` smaller.
fn grows(window: &AppWindow, pixels: (u32, u32)) -> bool {
    let current = window.pixels.get();
    pixels != current && pixels.0 >= current.0 && pixels.1 >= current.1
}

/// Draws and presents `window` at the client size `pixels`, if that is a
/// growth, which its next `WM_SIZE` then does not draw again.
fn prepare(surface: &Rc<Surface>, window: &AppWindow, pixels: (u32, u32)) {
    if !grows(window, pixels) {
        return;
    }
    window.prepared_size.set(None);
    resize_to(surface, window, pixels);
    paint(surface, window);
    let swap = window.swap.borrow();
    if swap
        .as_ref()
        .is_some_and(|chain| chain.size == pixels && chain.shows_a_frame())
    {
        window.prepared_size.set(Some(pixels));
    }
}

/// Converts an outer window rectangle to client pixel dimensions.
fn client_pixels_from_outer(
    mut outer: RECT,
    frameless: bool,
    frame_extents: (i32, i32, i32, i32),
) -> (u32, u32) {
    if !frameless {
        let (left, top, right, bottom) = frame_extents;
        outer.left += left;
        outer.top += top;
        outer.right -= right;
        outer.bottom -= bottom;
    }
    rect_pixels(outer)
}

/// Draws and presents `window` at the size `frame` is about to give it
/// *before* `SetWindowPos` grows the window (`WindowRequest::SetBounds`): the
/// swap chain then already holds the big frame while the window is still
/// small (DWM clips it), so the pixels it reveals on growing are never the
/// uncovered area past a small frame. Shrinking needs none of this: the old
/// frame is simply clipped to the smaller window.
fn prepare_growth(
    surface: &Rc<Surface>,
    window: &AppWindow,
    frame: &nsh_core::desktop::WindowFrame,
) {
    if !window.is_opened() || !crate::window::is_paintable(window.hwnd) {
        return;
    }
    // Composed (web view) windows place their own content; leave them be.
    if window.web.borrow().upgrade().is_some() {
        return;
    }
    let hwnd = window.hwnd;
    // Maximized / full screen: `set_bounds` restores the window first.
    // SAFETY: plain query of a live window.
    if unsafe { IsZoomed(hwnd) }.as_bool() || crate::window::is_full_screen(hwnd) {
        return;
    }
    let Some(outer) = crate::window_state::target_outer_rect_same_scale(hwnd, frame) else {
        return;
    };
    let frameless = crate::window::shell(hwnd).is_none_or(|s| s.attrs().frameless());
    let extents = if frameless {
        (0, 0, 0, 0)
    } else {
        crate::window::frame_extents(hwnd)
    };
    prepare(
        surface,
        window,
        client_pixels_from_outer(outer, frameless, extents),
    );
}

struct PaintingGuard<'a>(&'a Cell<bool>);

impl Drop for PaintingGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// Fires when [`crate::surface::RETRY_TIMER`] elapses on an app window.
fn retry_timer_fired(surface: &Rc<Surface>, window: &AppWindow) {
    crate::surface::disarm_retry(window.hwnd, &window.retry_armed);
    if crate::window::is_paintable(window.hwnd) {
        paint(surface, window);
    } else {
        window.retry_count.set(0);
        window.invalid.set(false);
    }
}

/// Draws `window` (`WM_PAINT`, and at once when resized).
fn paint(surface: &Rc<Surface>, window: &AppWindow) {
    if window.painting.get() {
        return;
    }
    window.invalid.set(false);
    crate::surface::disarm_retry(window.hwnd, &window.retry_armed);
    // Its swap chain was released: the restore's `WM_SIZE` makes another.
    if crate::window::is_minimized(window.hwnd) {
        return;
    }
    let mut result = {
        window.painting.set(true);
        let _guard = PaintingGuard(&window.painting);
        let web = window.web.borrow().upgrade();
        crate::render::window_frame(
            surface,
            crate::render::WindowFrame {
                root: &window.view,
                hwnd: window.hwnd,
                base: window.composition.as_deref(),
                composition: web.as_deref(),
                swap: &window.swap,
                target_scale: &window.target_scale,
                size: window.pixels.get(),
                scale: window.scale.get(),
                placed: &window.placed,
                composed: &window.composed,
                damage: &window.damage,
            },
        )
    };
    if window.pending_release.replace(false) && !crate::window::is_paintable(window.hwnd) {
        release_surface(window);
        surface.visibility_changed();
        return;
    }
    // Overlays shown beyond it changed with the rest of its tree: their popup
    // windows draw them before finalizing retry bookkeeping.
    if result != crate::render::FrameResult::Retry
        && crate::popup::paint(surface, Some(window.hwnd))
    {
        result = crate::render::FrameResult::Retry;
    }
    match result {
        crate::render::FrameResult::Done => {
            crate::surface::cancel_retry(window.hwnd, &window.retry_count, &window.retry_armed);
        }
        crate::render::FrameResult::Deferred => {
            crate::surface::cancel_retry(window.hwnd, &window.retry_count, &window.retry_armed);
            if crate::window::is_paintable(window.hwnd) && window.swap.borrow().is_some() {
                window.invalid.set(true);
            }
        }
        crate::render::FrameResult::Retry => {
            if crate::window::is_paintable(window.hwnd)
                && !crate::surface::schedule_retry(
                    window.hwnd,
                    &window.retry_count,
                    &window.retry_armed,
                    &window.invalid,
                )
            {
                log::warn!("swap-chain retry budget exhausted for app window");
            }
        }
        crate::render::FrameResult::Failed => {
            crate::surface::cancel_retry(window.hwnd, &window.retry_count, &window.retry_armed);
        }
    }
}

/// The windows of the app's own whose anchored overlays may show in popup
/// windows ([`crate::popup`]): each one's dialog root, native window and
/// root view.
pub(crate) fn hosts(surface: &Surface) -> Vec<(NodeId, HWND, NshView)> {
    surface
        .windows
        .borrow()
        .iter()
        .filter(|w| !w.closed.get())
        .map(|w| (w.id, w.hwnd, w.view.clone()))
        .collect()
}

/// Whether `f` holds for one of [`hosts`] (its native window and root
/// view), without collecting them: what each batch asks first.
pub(crate) fn hosts_any(surface: &Surface, mut f: impl FnMut(HWND, &NshView) -> bool) -> bool {
    surface
        .windows
        .borrow()
        .iter()
        .any(|w| !w.closed.get() && f(w.hwnd, &w.view))
}

// --- Policies ---------------------------------------------------------------------------

/// The user asked to close window `id` (`WM_CLOSE`), as `reason` says: the
/// app hears it, and with `closeOnPress` the window closes at once.
pub(crate) fn close_press(surface: &Surface, id: NodeId, reason: CloseReason) {
    let Some(window) = get(surface, id) else {
        return;
    };
    let closes = crate::window::shell(window.hwnd).is_none_or(|s| s.attrs().close_on_press);
    report(surface, id, WindowEvent::ClosePress { reason });
    if closes {
        closed(surface, id, WindowCloseCause::ClosePress);
    }
}

/// Closes window `id` by itself, for `cause`: it hides (the windows it
/// owns with it) and tells the app, which removes its root.
pub(crate) fn closed(surface: &Surface, id: NodeId, cause: WindowCloseCause) {
    let Some(window) = get(surface, id) else {
        return;
    };
    if window.closed.replace(true) {
        return;
    }
    release_children(surface, window.hwnd, true);
    release_owner(surface, &window);
    // SAFETY: a plain call on the window, alive while listed.
    let _ = unsafe { ShowWindow(window.hwnd, SW_HIDE) };
    report(surface, id, WindowEvent::Closed { cause });
}

/// The windows of the app's own that `owner` owns: they close with it
/// (`report`: told as `ParentClose`), and are let go of, so that the system
/// does not destroy them with it before the app removes their roots.
fn release_children(surface: &Surface, owner: HWND, report: bool) {
    let children: Vec<Rc<AppWindow>> = surface
        .windows
        .borrow()
        .iter()
        .filter(|w| w.owner == Some(owner))
        .cloned()
        .collect();
    for child in children {
        if report {
            closed(surface, child.id, WindowCloseCause::ParentClose);
        } else {
            release_children(surface, child.hwnd, false);
        }
        // SAFETY: a plain call on a live window of this thread.
        unsafe {
            SetWindowLongPtrW(child.hwnd, GWLP_HWNDPARENT, 0);
        }
    }
}

/// Whether app window `id` closes on Escape (`closeOnEscape`).
pub(crate) fn closes_on_escape(surface: &Surface, id: NodeId) -> bool {
    get(surface, id)
        .and_then(|w| crate::window::shell(w.hwnd))
        .is_some_and(|s| s.attrs().close_on_escape)
}

/// Escape in a window with `closeOnEscape` closes it (the keys the app
/// binds come first). True when it did.
pub(crate) fn escape(surface: &Surface, event: &KeyEvent) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
    let m = event.modifiers;
    if event.vk != VK_ESCAPE.0 || event.repeat || m.ctrl || m.alt || m.shift || m.meta {
        return false;
    }
    let id = surface.input_root().id();
    if !closes_on_escape(surface, id) {
        return false;
    }
    closed(surface, id, WindowCloseCause::Escape);
    true
}

/// Window `hwnd` lost the focus, once the activation settled: with
/// `closeOnBlur` it closes, unless the focus went to a window it owns (a
/// popup of its own) or nowhere of the system's (a menu of its own).
fn blur(surface: &Surface, window: &AppWindow) {
    let hwnd = window.hwnd;
    // SAFETY: a plain query.
    let visible = unsafe { IsWindowVisible(hwnd).as_bool() };
    // In a background app: the window that would have the keyboard.
    let mut active = crate::window::foreground();
    if !visible || window.closed.get() {
        return;
    }
    if !crate::window::shell(hwnd).is_some_and(|s| s.attrs().close_on_blur) {
        return;
    }
    while !active.is_invalid() {
        if active == hwnd {
            return;
        }
        // SAFETY: a plain query.
        active = unsafe { GetWindow(active, GW_OWNER) }.unwrap_or_default();
    }
    closed(surface, window.id, WindowCloseCause::Blur);
}

// --- State ------------------------------------------------------------------------------

/// Window `id` moved, was resized, shown, hidden, focused or put in another
/// mode: reported at once, except a move or a resize, reported once it
/// settles (the end of the user's drag, or a moment without another).
pub(crate) fn state_changed(surface: &Surface, id: NodeId) {
    let Some(window) = get(surface, id) else {
        return;
    };
    if !window.is_opened() {
        return;
    }
    let hwnd = window.hwnd;
    if crate::window::shell(hwnd).is_some_and(|s| s.sizing.get()) {
        return;
    }
    let Some(next) = crate::window_state::state(hwnd) else {
        return;
    };
    let settled = window.state.get().is_some_and(|last| {
        last.mode == next.mode
            && last.minimized == next.minimized
            && last.visible == next.visible
            && last.focused == next.focused
            && last.display == next.display
            && last.scale_factor == next.scale_factor
    });
    if settled {
        // SAFETY: a timer on a live window, restarted by each change.
        unsafe { SetTimer(Some(hwnd), STATE_TIMER, STATE_WAIT_MS, None) };
    } else {
        report_now(surface, &window);
    }
}

fn report_now(surface: &Surface, window: &AppWindow) {
    // SAFETY: the timer of this window, if it runs.
    let _ = unsafe { KillTimer(Some(window.hwnd), STATE_TIMER) };
    // Its title bar's area, before its first state.
    title_bar_changed(
        surface,
        window.id,
        crate::chrome::title_bar_area(window.hwnd),
    );
    let Some(state) = crate::window_state::state(window.hwnd) else {
        return;
    };
    if window.state.replace(Some(state)) != Some(state) {
        report(surface, window.id, WindowEvent::State(Box::new(state)));
    }
}

/// The area of window `id`'s hidden title bar is now `area`.
pub(crate) fn title_bar_changed(surface: &Surface, id: NodeId, area: Edges<Points>) {
    let Some(window) = get(surface, id) else {
        return;
    };
    let Some(shell) = crate::window::shell(window.hwnd) else {
        return;
    };
    // Reported as soon as the window exists (its creation sets the
    // attributes), not once it shows: the app's first frame reserves the
    // area, as it can on macOS and Linux. Its state still follows once it
    // shows.
    if shell.title_bar.replace(Some(area)) != Some(area) {
        report(surface, id, WindowEvent::TitleBar(area));
    }
}

/// The content view of the app's first top-level `<Window>`, if it opened
/// one.
#[cfg(feature = "dev")]
pub(crate) fn main_content(surface: &Surface) -> Option<NshView> {
    let windows = surface.windows.borrow();
    windows
        .iter()
        .filter(|w| w.owner.is_none())
        .min_by_key(|w| w.id)
        .map(|w| w.view.clone())
}

/// What window `id` is now, as the app reads it (the test agent).
#[cfg(feature = "dev")]
pub(crate) fn state(surface: &Surface, id: NodeId) -> Option<WindowState> {
    crate::window_state::state(get(surface, id)?.hwnd)
}

/// Whether any non-hidden, non-closed app window is still waiting to show its
/// first frame (the test agent).
#[cfg(feature = "dev")]
pub(crate) fn opening(surface: &Surface) -> bool {
    surface.windows.try_borrow().is_ok_and(|windows| {
        windows
            .iter()
            .any(|w| !w.is_opened() && !w.hidden.get() && !w.closed.get())
    })
}

// --- Messages ---------------------------------------------------------------------------

/// The messages of the window showing dialog root `id` that are not the
/// surface's input: `Some(result)` when handled here (`Some(None)`: the
/// system's default handling), `None` for the surface's input handling.
pub(crate) fn handle(
    surface: &Rc<Surface>,
    id: NodeId,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<Option<LRESULT>> {
    let window = get(surface, id);
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: paired Begin / EndPaint on this window.
            unsafe { BeginPaint(hwnd, &mut ps) };
            if let Some(window) = &window
                && crate::window::is_paintable(hwnd)
            {
                paint(surface, window);
            }
            // SAFETY: as above.
            let _ = unsafe { EndPaint(hwnd, &ps) };
            Some(Some(LRESULT(0)))
        }
        crate::window::WM_NSH_PAINT => {
            // Drawn now: a pending `WM_PAINT` would only draw the same frame
            // again.
            // SAFETY: a plain call on this window.
            let _ = unsafe { windows::Win32::Graphics::Gdi::ValidateRect(Some(hwnd), None) };
            if let Some(window) = &window
                && crate::window::is_paintable(hwnd)
            {
                paint(surface, window);
            }
            Some(Some(LRESULT(0)))
        }
        WM_ERASEBKGND => Some(Some(LRESULT(1))),
        WM_EXITSIZEMOVE => {
            if let Some(window) = &window {
                window.prepared_size.set(None);
                // Windows can end a drag without applying its last proposal.
                let pixels = client_pixels(hwnd);
                if window.pixels.get() != pixels {
                    resize_to(surface, window, pixels);
                    paint(surface, window);
                }
            }
            None
        }
        WM_SIZE => {
            // The frame's material follows the zoom state.
            crate::shell::zoom_changed(hwnd);
            if let Some(window) = &window {
                let minimized = wparam.0 == SIZE_MINIMIZED as usize;
                let paintable = !minimized && crate::window::is_paintable(hwnd);
                let pixels = client_pixels(hwnd);
                if paintable
                    && window.prepared_size.take() == Some(pixels)
                    && window.scale.get() == crate::window::dpi(hwnd) as f32 / 96.0
                {
                    surface.visibility_changed();
                    if wparam.0 == SIZE_MAXIMIZED as usize {
                        report_now(surface, window);
                    }
                    return Some(Some(LRESULT(0)));
                }
                // What DWM shows past the last frame meanwhile, as the main
                // window's.
                if paintable {
                    fill_background(surface, id, hwnd);
                }
                resize_to(surface, window, pixels);
                if minimized {
                    release_surface(window);
                    surface.visibility_changed();
                } else if paintable {
                    // Drawn now, so that it never shows stretched or stale
                    // pixels while it is resized or restored from minimize.
                    paint(surface, window);
                    surface.visibility_changed();
                }
            }
            Some(Some(LRESULT(0)))
        }
        WM_DPICHANGED => {
            // SetWindowPos can synchronously report bounds through WM_WINDOWPOSCHANGED.
            crate::window_state::displays_changed(surface);
            // In full screen it keeps covering its monitor.
            if !crate::window::is_full_screen(hwnd) && !crate::window_state::placing(hwnd) {
                // SAFETY: `lparam` is the suggested window rectangle.
                let r = unsafe { &*(lparam.0 as *const RECT) };
                // SAFETY: plain call on this window.
                let _ = unsafe {
                    SetWindowPos(
                        hwnd,
                        None,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                };
            }
            if let Some(window) = &window {
                resized(surface, window);
            }
            crate::chrome::dpi_changed(surface, hwnd);
            crate::window_icons::dpi_changed(hwnd);
            crate::native::dpi_changed(surface, hwnd);
            // Re-emit window state in case `SetWindowPos` was skipped (full screen or placing).
            state_changed(surface, id);
            Some(Some(LRESULT(0)))
        }
        crate::window::WM_NSH_SHOW => {
            if let Some(window) = &window {
                first_show(surface, window);
            }
            Some(Some(LRESULT(0)))
        }
        crate::window::WM_NSH_BLUR => {
            if let Some(window) = &window {
                blur(surface, window);
            }
            Some(Some(LRESULT(0)))
        }
        // The window's own handling: its mouse leave tracking.
        WM_TIMER if wparam.0 == crate::chrome::RECHECK_TIMER => None,
        WM_TIMER => {
            if let Some(window) = &window {
                match wparam.0 {
                    SHOW_TIMER => first_show(surface, window),
                    STATE_TIMER => report_now(surface, window),
                    crate::surface::RETRY_TIMER => retry_timer_fired(surface, window),
                    _ => return Some(None),
                }
            }
            Some(Some(LRESULT(0)))
        }
        // Its own tree: the views of its dialog root.
        WM_GETOBJECT => Some(crate::access::get_object(surface, id, hwnd, wparam, lparam)),
        // A context menu this window asked for (`Menu.popup` in it).
        crate::window::WM_NSH_MENU => {
            crate::chrome::show_popup(surface, hwnd);
            Some(Some(LRESULT(0)))
        }
        // Its menu bar (the application menu's): drawn dark with the app,
        // its items acting on this window.
        WM_NCPAINT => {
            // SAFETY: default handling, then the dark menu bar's line.
            let r = unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            crate::chrome::paint_menu_bar_line(surface, hwnd);
            Some(Some(r))
        }
        // `WM_UAHDRAWMENU`, `WM_UAHDRAWMENUITEM`.
        0x0091 | 0x0092 => Some(crate::chrome::draw_menu_bar(surface, hwnd, msg, lparam)),
        WM_COMMAND if (wparam.0 >> 16) & 0xFFFF == 0 && lparam.0 == 0 => {
            crate::chrome::menu_command(surface, hwnd, (wparam.0 & 0xFFFF) as u16);
            Some(Some(LRESULT(0)))
        }
        // The system's handling (its bar goes in `crate::window`'s).
        WM_COMMAND | WM_DESTROY => Some(None),
        m if m >= WM_APP => {
            if m == crate::notifications::taskbar_button_created() {
                crate::notifications::reapply_badge(surface, hwnd);
                crate::shell::button_created(hwnd);
            }
            Some(None)
        }
        _ => None,
    }
}

/// While the window showing dialog root `id` handles input, the surface's
/// input picks views in its root.
pub(crate) fn enter(surface: &Surface, id: NodeId) -> Option<InputRoot<'_>> {
    let view = get(surface, id)?.view.clone();
    let outer = surface.input_root.replace(Some(view));
    Some(InputRoot { surface, outer })
}

/// Restores the surface's input root when dropped ([`enter`]).
pub(crate) struct InputRoot<'a> {
    surface: &'a Surface,
    outer: Option<NshView>,
}

impl Drop for InputRoot<'_> {
    fn drop(&mut self) {
        *self.surface.input_root.borrow_mut() = self.outer.take();
    }
}

/// Dialog root `view` was removed: its window goes. Whether it had one.
pub(crate) fn removed(surface: &Surface, view: &NshView) -> bool {
    let window = {
        let mut windows = surface.windows.borrow_mut();
        let Some(i) = windows.iter().position(|w| w.id == view.id()) else {
            return false;
        };
        windows.remove(i)
    };
    // The windows it owns close with it, and stay until their roots go.
    release_children(surface, window.hwnd, !window.closed.get());
    destroy(surface, &window);
    // Another window may be the primary one now.
    surface.window_environment();
    // It no longer counts as shown.
    crate::system::lifecycle_changed(surface);
    true
}

/// The size and scale of the app's primary window: the first of its own
/// windows still open that has a size (not minimized when it opened).
/// `None` while it shows none.
pub(crate) fn primary(surface: &Surface) -> Option<(Size<Points>, f32)> {
    surface
        .windows
        .borrow()
        .iter()
        .find_map(|w| w.reported.get().map(|size| (size, w.scale.get())))
}

/// Closes every window of the app's own (the app stopped).
pub(crate) fn close_all(surface: &Surface) {
    let windows = std::mem::take(&mut *surface.windows.borrow_mut());
    for window in &windows {
        destroy(surface, window);
    }
    surface.window_environment();
    crate::system::lifecycle_changed(surface);
}

fn destroy(surface: &Surface, window: &AppWindow) {
    window.closed.set(true);
    release_owner(surface, window);
    // SAFETY: cancelling any pending timers on the window being destroyed.
    unsafe {
        let _ = KillTimer(Some(window.hwnd), SHOW_TIMER);
        let _ = KillTimer(Some(window.hwnd), STATE_TIMER);
        let _ = KillTimer(Some(window.hwnd), crate::surface::RETRY_TIMER);
    }
    // The dialogs it showed go with it, answered as dismissed.
    crate::system::window_closing(surface, window.id);
    // Its views keep their trees, but the window that showed them is gone:
    // no view of it holds the keyboard focus, queued text input, or pointer hover any more.
    crate::keyboard::forget_window(surface, window.id);
    crate::text_input::forget_window(surface, window.id);
    crate::input::window_closed(surface, &window.view);
    window.view.clear_invalidate();
    // What it hosts does not go with its native window: web views close,
    // components' windows go back to the main window, hidden.
    crate::native::window_closing(surface, window.hwnd);
    window.placed.borrow_mut().clear();
    window.composed.borrow_mut().clear();
    release_surface(window);
    crate::file_drop::window_closing(surface, window.hwnd);
    crate::box_none::forget(window.hwnd);
    // SAFETY: plain calls on a window of this thread, if it is still there
    // (the system destroys owned windows with their owner).
    unsafe {
        if IsWindow(Some(window.hwnd)).as_bool() {
            let _ = DestroyWindow(window.hwnd);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use nsh_core::{
        ViewKind,
        desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes},
    };

    use super::*;

    /// A window's hidden title bar is known when the window is made, not
    /// only once it shows: the platform reports it then, so the app's first
    /// frame reserves the controls. Its first state still comes once it
    /// shows.
    #[test]
    fn a_hidden_title_bar_is_known_before_the_window_shows() {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let id: NodeId = 7;
        let view = NshView::new(id, ViewKind::Modal);
        let mut title_bar = TitleBarOptions::default();
        title_bar.style = TitleBarStyle::Hidden;
        title_bar.height = Some(Points(40.0));
        let mut attributes = WindowAttributes::default();
        attributes.title_bar = Some(title_bar);
        let hwnd = crate::window::create_app_window(
            surface,
            id,
            WindowKind::Normal,
            &attributes,
            None,
            false,
        )
        .unwrap();
        surface.windows.borrow_mut().push(Rc::new(AppWindow {
            id,
            name: String::new(),
            hwnd,
            view,
            owner: None,
            modal: false,
            composition: None,
            web: RefCell::default(),
            placed: RefCell::default(),
            composed: RefCell::default(),
            swap: RefCell::new(None),
            target_scale: Cell::new(0.0),
            pixels: Cell::new((0, 0)),
            scale: Cell::new(1.0),
            prepared_size: Cell::new(None),
            invalid: Cell::new(false),
            painting: Cell::new(false),
            pending_release: Cell::new(false),
            retry_count: Cell::new(0),
            retry_armed: Cell::new(false),
            damage: crate::surface::Damage::new_full(id),
            positioned: Cell::new(true),
            reported: Cell::new(None),
            show_state: Cell::new(ShowState::Waiting { focus: false }),
            closed: Cell::new(false),
            hidden: Cell::new(false),
            state: Cell::new(None),
        }));
        // Its attributes, as `open` sets them.
        let mut resolved = crate::shell::Attrs::of_kind(WindowKind::Normal);
        resolved.merge(&attributes);
        crate::shell::sync(surface, hwnd, None, resolved);
        let area = crate::chrome::title_bar_area(hwnd);
        assert!(area.top.0 > 0.0 && area.right.0 > 0.0, "{area:?}");
        assert_eq!(
            crate::window::shell(hwnd).unwrap().title_bar.get(),
            Some(area),
            "the area is reported before the first show"
        );
        assert!(!get(surface, id).unwrap().is_opened(), "not shown yet");
        // SAFETY: the test's own window.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        surface.windows.borrow_mut().clear();
        assert_eq!(
            crate::file_requests::dialog_owner(surface),
            surface.hwnd(),
            "embedded hosts without app windows fall back to the host HWND"
        );
    }

    fn make_test_window(surface: &Rc<Surface>, id: NodeId) -> (HWND, NshView) {
        let view = NshView::new(id, ViewKind::Modal);
        view.set_invalidate(Rc::new(|_| {}));
        let attributes = WindowAttributes::default();
        let hwnd = crate::window::create_app_window(
            surface,
            id,
            WindowKind::Normal,
            &attributes,
            None,
            false,
        )
        .unwrap();
        surface.windows.borrow_mut().push(Rc::new(AppWindow {
            id,
            name: String::new(),
            hwnd,
            view: view.clone(),
            owner: None,
            modal: false,
            composition: None,
            web: RefCell::default(),
            placed: RefCell::default(),
            composed: RefCell::default(),
            swap: RefCell::new(None),
            target_scale: Cell::new(0.0),
            pixels: Cell::new((0, 0)),
            scale: Cell::new(1.0),
            prepared_size: Cell::new(None),
            invalid: Cell::new(false),
            painting: Cell::new(false),
            pending_release: Cell::new(false),
            retry_count: Cell::new(0),
            retry_armed: Cell::new(false),
            damage: crate::surface::Damage::new_full(id),
            positioned: Cell::new(true),
            reported: Cell::new(None),
            show_state: Cell::new(ShowState::Waiting { focus: false }),
            closed: Cell::new(false),
            hidden: Cell::new(false),
            state: Cell::new(None),
        }));
        (hwnd, view)
    }

    #[test]
    fn only_the_window_of_the_focused_field_takes_the_ime() {
        use nsh_core::InputConfig;
        use windows::Win32::UI::{
            Input::Ime::{ImmGetContext, ImmReleaseContext},
            WindowsAndMessaging::{GetSystemMetrics, SM_IMMENABLED},
        };

        // SAFETY: plain system metric query.
        assert_ne!(
            unsafe { GetSystemMetrics(SM_IMMENABLED) },
            0,
            "IMM is not enabled on this machine"
        );

        let has_ime = |hwnd: HWND| -> bool {
            // SAFETY: checks whether `hwnd` currently holds an associated IMC.
            unsafe {
                let himc = ImmGetContext(hwnd);
                if himc.is_invalid() {
                    return false;
                }
                let _ = ImmReleaseContext(hwnd, himc);
                true
            }
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let host = surface.hwnd();
        let (hwnd_a, root_a) = make_test_window(surface, 7);
        let (hwnd_b, root_b) = make_test_window(surface, 8);

        let input_a = NshView::new(10, ViewKind::Input);
        input_a.insert_before(&root_a, None);
        crate::text_input::create(surface, &input_a);

        let input_b = NshView::new(11, ViewKind::Input);
        input_b.insert_before(&root_b, None);
        crate::text_input::create(surface, &input_b);

        crate::text_input::focus(&input_a);
        assert!(has_ime(hwnd_a), "focused field's window must have IME");
        assert!(has_ime(host), "host window must keep IME for RichEdit");
        assert!(!has_ime(hwnd_b), "unfocused window B must not have IME");

        crate::text_input::config(
            surface,
            &input_b,
            &InputConfig {
                secure: true,
                ..Default::default()
            },
        );
        crate::text_input::focus(&input_b);
        assert!(!has_ime(hwnd_a), "window A must detach on secure focus");
        assert!(
            !has_ime(hwnd_b),
            "secure field's window B must not have IME"
        );
        assert!(!has_ime(host), "host must detach on secure focus");

        crate::text_input::focus(&input_a);
        assert!(has_ime(hwnd_a) && has_ime(host));
        crate::text_input::blur(&input_a);
        assert!(!has_ime(hwnd_a));
        assert!(!has_ime(hwnd_b));
        assert!(!has_ime(host));

        // A newly created window detaches IME on its first WM_SETFOCUS when no
        // field is focused.
        let (hwnd_c, _root_c) = make_test_window(surface, 9);
        crate::text_input::window_focus_for(surface, 9, true);
        assert!(!has_ime(hwnd_c), "new unfocused window C must detach IME");

        crate::text_input::stopped(surface);
        // SAFETY: the test's own windows.
        unsafe {
            let _ = DestroyWindow(hwnd_a);
            let _ = DestroyWindow(hwnd_b);
            let _ = DestroyWindow(hwnd_c);
        }
        surface.windows.borrow_mut().clear();
    }

    #[test]
    fn notify_composition_targets_focused_app_window_instead_of_hidden_host() {
        use nsh_core::{EventKind, InputConfig, MountItem, ViewStyle};
        use windows::Win32::UI::{
            Input::{
                Ime::{CPS_CANCEL, CPS_COMPLETE},
                KeyboardAndMouse::{VK_ESCAPE, VK_RETURN},
            },
            WindowsAndMessaging::DestroyWindow,
        };

        let key_event = |vk: u16| crate::input::KeyEvent {
            vk,
            down: true,
            repeat: false,
            modifiers: Default::default(),
            scan: 0,
            extended: false,
            sys: false,
            translated: false,
            time: None,
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let host = surface.hwnd();
        let (hwnd_a, root_a) = make_test_window(surface, 20);
        let (hwnd_b, root_b) = make_test_window(surface, 21);

        let input_a = NshView::new(30, ViewKind::Input);
        input_a.insert_before(&root_a, None);
        crate::text_input::create(surface, &input_a);

        let input_b = NshView::new(31, ViewKind::Input);
        input_b.insert_before(&root_b, None);
        crate::text_input::create(surface, &input_b);

        let root_input = NshView::new(32, ViewKind::Input);
        root_input.insert_before(&surface.root, None);
        crate::text_input::create(surface, &root_input);

        // Non-composing focus switch must not call ImmNotifyIME.
        crate::text_input::focus(&input_a);
        let (_, log) = crate::text_input::record_composition_notifications_for_test(true, || {
            crate::text_input::focus(&input_b);
        });
        assert!(log.is_empty(), "non-composing blur should not notify IME");

        // Commit / cancel with synchronous WM_IME_ENDCOMPOSITION dispatch.
        crate::text_input::focus(&input_a);
        crate::text_input::start_ime_composition_for_test(surface, &input_a);
        let (_, log) = crate::text_input::record_composition_notifications_for_test(true, || {
            crate::text_input::commit_composition(&input_a);
        });
        assert_eq!(log, vec![(hwnd_a, CPS_COMPLETE)]);
        assert!(!crate::text_input::composing_focused(surface));

        crate::text_input::start_ime_composition_for_test(surface, &input_a);
        crate::text_input::value(&input_a, "draft", 1);
        let (_, log) = crate::text_input::record_composition_notifications_for_test(true, || {
            crate::text_input::commit_composition(&input_a);
        });
        assert_eq!(log, vec![(hwnd_a, CPS_CANCEL)]);
        assert!(!crate::text_input::composing_focused(surface));

        crate::text_input::start_ime_composition_for_test(surface, &input_a);
        let (_, log) = crate::text_input::record_composition_notifications_for_test(true, || {
            let _a = enter(surface, 20);
            assert!(crate::text_input::key(surface, &key_event(VK_RETURN.0)));
        });
        assert_eq!(log, vec![(hwnd_a, CPS_COMPLETE)]);
        assert!(!crate::text_input::composing_focused(surface));

        crate::text_input::start_ime_composition_for_test(surface, &input_a);
        let (_, log) = crate::text_input::record_composition_notifications_for_test(true, || {
            let _a = enter(surface, 20);
            assert!(crate::text_input::key(surface, &key_event(VK_ESCAPE.0)));
        });
        assert_eq!(log, vec![(hwnd_a, CPS_CANCEL)]);
        assert!(!crate::text_input::composing_focused(surface));

        let pointer_down = crate::view::ItemPointer {
            kind: crate::input::PointerKind::Down,
            x: 4.0,
            y: 4.0,
            clicks: 1,
            modifiers: Default::default(),
            button: 0,
            pointer: 1,
            touch: false,
            pen: false,
        };
        crate::text_input::start_ime_composition_for_test(surface, &input_a);
        let (_, log) = crate::text_input::record_composition_notifications_for_test(true, || {
            crate::text_input::pointer(surface, &input_a, &pointer_down);
        });
        assert_eq!(log, vec![(hwnd_a, CPS_COMPLETE)]);

        // Moving focus from window A to window B notifies window A once (not the hidden host).
        crate::text_input::start_ime_composition_for_test(surface, &input_a);
        let (_, log) = crate::text_input::record_composition_notifications_for_test(true, || {
            crate::text_input::focus(&input_b);
        });
        assert_eq!(log, vec![(hwnd_a, CPS_COMPLETE)]);

        // Turning a focused composing field secure cancels on its window before detaching IME.
        crate::text_input::focus(&input_a);
        crate::text_input::start_ime_composition_for_test(surface, &input_a);
        let (_, log) = crate::text_input::record_composition_notifications_for_test(true, || {
            crate::text_input::config(
                surface,
                &input_a,
                &InputConfig {
                    secure: true,
                    ..Default::default()
                },
            );
        });
        assert_eq!(log, vec![(hwnd_a, CPS_CANCEL)]);

        // Silent drop on a still-mounted field cancels once with no re-entrancy or JS events.
        crate::text_input::config(surface, &input_a, &InputConfig::default());
        {
            let mut state = input_a.state_mut();
            state.events.set(EventKind::ChangeText, true);
            state.events.set(EventKind::CompositionChange, true);
        }
        crate::text_input::focus(&input_a);
        crate::text_input::start_ime_composition_for_test(surface, &input_a);
        surface.take_events();
        let (_, log) = crate::text_input::record_composition_notifications_for_test(true, || {
            crate::text_input::removed(surface, &input_a);
        });
        assert_eq!(log, vec![(hwnd_a, CPS_CANCEL)]);
        assert!(
            surface.take_events().is_empty(),
            "drop_quietly must not emit events during synchronous WM_IME_ENDCOMPOSITION"
        );

        // Even if the field is already unparented before removed() runs, Editor::shown_in keeps
        // hwnd_a and synchronous WM_IME_ENDCOMPOSITION must not re-enter drop_quietly().
        crate::text_input::focus(&input_a);
        crate::text_input::start_ime_composition_for_test(surface, &input_a);
        surface.take_events();
        input_a.unparent();
        let (_, log) = crate::text_input::record_composition_notifications_for_test(true, || {
            crate::text_input::removed(surface, &input_a);
        });
        assert_eq!(log, vec![(hwnd_a, CPS_CANCEL)]);
        assert!(surface.take_events().is_empty());

        // MountItem::ViewStyle { hidden: true } commits via move_focus BEFORE marking hidden,
        // so synchronous WM_IME_ENDCOMPOSITION is not hijacked into drop_quietly(CPS_CANCEL).
        {
            let mut m = surface.mounter.borrow_mut();
            m.apply(
                surface,
                &MountItem::Create {
                    id: 33,
                    kind: ViewKind::Input,
                },
            );
        }
        let mounted_input = surface.view(33).unwrap();
        mounted_input.insert_before(&root_a, None);
        crate::text_input::focus(&mounted_input);
        crate::text_input::start_ime_composition_for_test(surface, &mounted_input);
        let (_, log) = crate::text_input::record_composition_notifications_for_test(true, || {
            {
                let mut m = surface.mounter.borrow_mut();
                m.apply(
                    surface,
                    &MountItem::ViewStyle {
                        id: 33,
                        style: Box::new(ViewStyle {
                            hidden: true,
                            ..Default::default()
                        }),
                    },
                );
            }
            crate::keyboard::release_hidden_focus(surface);
        });
        assert_eq!(
            log,
            vec![(hwnd_a, CPS_COMPLETE)],
            "hiding a composing field must commit once without re-entering drop_quietly"
        );
        assert!(mounted_input.state().style.hidden);

        // Embedded fields under surface.root (no AppWindow) still notify the host HWND.
        crate::text_input::focus(&root_input);
        crate::text_input::start_ime_composition_for_test(surface, &root_input);
        let (_, log) = crate::text_input::record_composition_notifications_for_test(true, || {
            crate::text_input::commit_composition(&root_input);
        });
        assert_eq!(log, vec![(host, CPS_COMPLETE)]);

        crate::text_input::stopped(surface);
        // SAFETY: the test's own windows.
        unsafe {
            let _ = DestroyWindow(hwnd_a);
            let _ = DestroyWindow(hwnd_b);
        }
        surface.windows.borrow_mut().clear();
    }

    #[test]
    fn activation_target_ranks_focused_unminimized_and_minimized_windows() {
        let hwnd = |id: isize| HWND(id as *mut _);
        let window = |id: isize| ActivationCandidate {
            hwnd: hwnd(id),
            visible: true,
            enabled: true,
            focusable: true,
            minimized: false,
        };

        // Focused window wins over an older visible window.
        assert_eq!(
            select_activation_target([window(1), window(2)], hwnd(2)),
            Some(hwnd(2))
        );

        // Skips hidden, disabled (modal owner), and non-focusable (overlay) windows.
        assert_eq!(
            select_activation_target(
                [
                    ActivationCandidate {
                        visible: false,
                        ..window(1)
                    },
                    ActivationCandidate {
                        enabled: false,
                        ..window(2)
                    },
                    ActivationCandidate {
                        focusable: false,
                        ..window(3)
                    },
                    window(4),
                ],
                hwnd(99),
            ),
            Some(hwnd(4))
        );

        // Prefers an unminimized visible window over an older minimized window.
        assert_eq!(
            select_activation_target(
                [
                    ActivationCandidate {
                        minimized: true,
                        ..window(1)
                    },
                    window(2),
                ],
                hwnd(99),
            ),
            Some(hwnd(2))
        );

        // Falls back to the oldest minimized window when none is open on screen.
        assert_eq!(
            select_activation_target(
                [
                    ActivationCandidate {
                        minimized: true,
                        ..window(1)
                    },
                    ActivationCandidate {
                        minimized: true,
                        ..window(2)
                    },
                ],
                hwnd(99),
            ),
            Some(hwnd(1))
        );

        // Falls back to the embedding host when app windows are unavailable, and
        // returns None when all windows (including the hidden host) are hidden.
        assert_eq!(
            select_activation_target(
                [
                    ActivationCandidate {
                        visible: false,
                        ..window(1)
                    },
                    window(10),
                ],
                hwnd(99),
            ),
            Some(hwnd(10))
        );
        assert_eq!(
            select_activation_target(
                [
                    ActivationCandidate {
                        visible: false,
                        ..window(1)
                    },
                    ActivationCandidate {
                        visible: false,
                        ..window(10)
                    },
                ],
                hwnd(99),
            ),
            None
        );
    }

    /// A view in a window of the app's own (`<Window>`) that listens for
    /// file drops makes that window an OLE drop destination, not only the
    /// main window: Explorer looks the destination up on the window under
    /// the pointer (#3395).
    #[test]
    fn a_window_of_the_apps_own_takes_file_drops() {
        use windows::{
            Win32::{System::Ole::OleInitialize, UI::WindowsAndMessaging::GetPropW},
            core::w,
        };

        // SAFETY: OLE on this test's thread, as the app's UI thread has it.
        let _ = unsafe { OleInitialize(None) };
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let id: NodeId = 7;
        let view = NshView::new(id, ViewKind::Modal);
        let hwnd = crate::window::create_app_window(
            surface,
            id,
            WindowKind::Normal,
            &WindowAttributes::default(),
            None,
            false,
        )
        .unwrap();
        surface.windows.borrow_mut().push(Rc::new(AppWindow {
            id,
            name: String::new(),
            hwnd,
            view: view.clone(),
            owner: None,
            modal: false,
            composition: None,
            web: RefCell::default(),
            placed: RefCell::default(),
            composed: RefCell::default(),
            swap: RefCell::new(None),
            target_scale: Cell::new(0.0),
            pixels: Cell::new((0, 0)),
            scale: Cell::new(1.0),
            prepared_size: Cell::new(None),
            invalid: Cell::new(false),
            painting: Cell::new(false),
            pending_release: Cell::new(false),
            retry_count: Cell::new(0),
            retry_armed: Cell::new(false),
            damage: crate::surface::Damage::new_full(id),
            positioned: Cell::new(true),
            reported: Cell::new(None),
            show_state: Cell::new(ShowState::Waiting { focus: false }),
            closed: Cell::new(false),
            hidden: Cell::new(false),
            state: Cell::new(None),
        }));
        let registered = |hwnd: HWND| {
            // SAFETY: reads the property OLE's RegisterDragDrop sets.
            !unsafe { GetPropW(hwnd, w!("OleDropTargetInterface")) }.is_invalid()
        };
        view.state_mut().events.set(EventKind::FileDrop, true);
        crate::file_drop::events_changed(surface, &view);
        assert!(registered(hwnd), "the window showing the view takes drops");

        let window = get(surface, id).unwrap();
        destroy(surface, &window);
        surface.windows.borrow_mut().clear();
        crate::file_drop::reset(surface);
    }

    #[test]
    fn activation_target_skips_hidden_host_and_hidden_app_windows() {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let id: NodeId = 7;
        let view = NshView::new(id, ViewKind::Modal);
        let hwnd = crate::window::create_app_window(
            surface,
            id,
            WindowKind::Normal,
            &WindowAttributes::default(),
            None,
            false,
        )
        .unwrap();
        surface.windows.borrow_mut().push(Rc::new(AppWindow {
            id,
            name: String::new(),
            hwnd,
            view,
            owner: None,
            modal: false,
            composition: None,
            web: RefCell::default(),
            placed: RefCell::default(),
            composed: RefCell::default(),
            swap: RefCell::new(None),
            target_scale: Cell::new(0.0),
            pixels: Cell::new((0, 0)),
            scale: Cell::new(1.0),
            prepared_size: Cell::new(None),
            invalid: Cell::new(false),
            painting: Cell::new(false),
            pending_release: Cell::new(false),
            retry_count: Cell::new(0),
            retry_armed: Cell::new(false),
            damage: crate::surface::Damage::new_full(id),
            positioned: Cell::new(true),
            reported: Cell::new(None),
            show_state: Cell::new(ShowState::Waiting { focus: false }),
            closed: Cell::new(false),
            hidden: Cell::new(false),
            state: Cell::new(None),
        }));
        assert_eq!(activation_target(surface, surface.hwnd()), None);
        // SAFETY: the test's own window.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        surface.windows.borrow_mut().clear();
    }

    /// A window of the app's own shows the app's icon (`nsh.json`'s, which
    /// `nsh run` hands over as an `.ico` file) before it first shows, as the
    /// hidden host window does: in a `mount(App)` or `<Window>` app it is the
    /// window with the taskbar button (#3280).
    #[test]
    fn an_app_window_has_the_apps_icon() {
        use windows::Win32::UI::WindowsAndMessaging::{
            ICON_BIG, ICON_SMALL, SendMessageW, WM_GETICON,
        };
        if crate::window::has_own_icon() {
            // The executable's icon is the class's; nothing is set.
            return;
        }
        // A 16×16 32-bit icon, opaque blue: header, one entry, the bitmap
        // (twice the height for the AND mask), its pixels and its mask.
        let mut ico = vec![0, 0, 1, 0, 1, 0];
        let image = 40 + 16 * 16 * 4 + 16 * 4;
        ico.extend([16, 16, 0, 0, 1, 0, 32, 0]);
        ico.extend((image as u32).to_le_bytes());
        ico.extend(22u32.to_le_bytes());
        ico.extend(40u32.to_le_bytes());
        ico.extend(16i32.to_le_bytes());
        ico.extend(32i32.to_le_bytes());
        ico.extend([1, 0, 32, 0]);
        ico.extend([0; 24]);
        for _ in 0..16 * 16 {
            ico.extend([0xff, 0, 0, 0xff]);
        }
        ico.extend([0; 16 * 4]);
        let path = std::env::temp_dir().join(format!("nsh-test-icon-{}.ico", std::process::id()));
        std::fs::write(&path, &ico).unwrap();

        let options = crate::AppOptions {
            icon: Some(path.clone()),
            ..Default::default()
        };
        let app = crate::app::AppView::new(None, options).unwrap();
        let surface = app.surface();
        let hwnd = crate::window::create_app_window(
            surface,
            7,
            WindowKind::Normal,
            &WindowAttributes::default(),
            None,
            false,
        )
        .unwrap();
        let icon = |which: u32| {
            // SAFETY: a plain query of the test's own window.
            unsafe { SendMessageW(hwnd, WM_GETICON, Some(WPARAM(which as usize)), None) }.0
        };
        assert_ne!(icon(ICON_BIG), 0, "the taskbar's icon");
        assert_ne!(icon(ICON_SMALL), 0, "the title bar's icon");
        // SAFETY: the test's own window.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        let _ = std::fs::remove_file(path);
    }

    #[cfg(feature = "dev")]
    pub(crate) fn set_test_show_state(surface: &Surface, id: NodeId, state: u8) {
        if let Some(window) = get(surface, id) {
            window.show_state.set(match state {
                0 => ShowState::Waiting { focus: false },
                1 => ShowState::Opening { focus: false },
                _ => ShowState::Opened,
            });
        }
    }

    pub(crate) fn open_test_window(
        surface: &Rc<Surface>,
        id: NodeId,
        parent: Option<NodeId>,
    ) -> HWND {
        use nsh_core::{
            Command, MountItem,
            desktop::{WindowKind, WindowOptions},
        };
        let mut opts = OpenWindow::default();
        opts.options = WindowOptions::new(format!("window-{id}"));
        opts.options.kind = if parent.is_some() {
            WindowKind::Dialog
        } else {
            WindowKind::Normal
        };
        opts.options.attributes = WindowAttributes::for_kind(opts.options.kind);
        opts.options.modal = parent.is_some();
        opts.parent = parent;
        let mut m = surface.mounter.borrow_mut();
        for item in [
            MountItem::Create {
                id,
                kind: ViewKind::Modal,
            },
            MountItem::Insert {
                parent: ROOT_ID,
                child: id,
                before: None,
            },
            MountItem::Command {
                id,
                command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(Box::new(opts)))),
            },
        ] {
            m.apply(surface, &item);
        }
        m.end_batch(surface);
        hwnd_of(surface, id).unwrap()
    }

    /// Whether app window `id` has anything to draw again.
    pub(crate) fn has_test_damage(surface: &Surface, id: NodeId) -> bool {
        get(surface, id).unwrap().damage.has_pending()
    }

    /// Takes what changed in app window `id`, as its next frame does.
    pub(crate) fn take_test_damage(
        surface: &Surface,
        id: NodeId,
    ) -> Option<Vec<crate::view::WindowRect>> {
        let window = get(surface, id).unwrap();
        window.damage.take_for(&window.view)
    }

    pub(crate) fn set_test_scale(surface: &Surface, id: NodeId, scale: f32) {
        get(surface, id).unwrap().scale.set(scale);
    }

    pub(crate) fn paint_test_window(surface: &Rc<Surface>, id: NodeId, size: (u32, u32)) {
        let win = get(surface, id).expect("test app window");
        win.show_state.set(ShowState::Opened);
        win.positioned.set(true);
        win.pixels.set(size);
        win.view.state_mut().frame = Bounds::new(
            nsh_core::Point::new(Points(0.0), Points(0.0)),
            Size::new(Points(size.0 as f32), Points(size.1 as f32)),
        );
        if let Some(chain) = win.swap.borrow().as_ref() {
            let _ = chain.wait_ready();
        }
        win.damage.whole();
        paint(surface, &win);
    }

    #[test]
    fn normal_window_keeps_an_opaque_background_on_a_composition_swap_chain() {
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_ALPHA_MODE_IGNORE, DXGI_ALPHA_MODE_PREMULTIPLIED,
        };

        if crate::gfx::get().is_err() {
            return;
        }
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        open_test_window(surface, 7, None);
        paint_test_window(surface, 7, (160, 90));
        let window = get(surface, 7).unwrap();
        let expected = if crate::shell::system_backdrop(Backdrop::Window) != Backdrop::None {
            DXGI_ALPHA_MODE_PREMULTIPLIED
        } else {
            DXGI_ALPHA_MODE_IGNORE
        };
        assert_eq!(
            window.swap.borrow().as_ref().unwrap().alpha_mode(),
            expected
        );
        assert_eq!(background(surface, 7).0 & 0xff, 0xff);
    }

    /// A window opened with no backdrop tells DWM so (`DWMSBT_NONE`), not
    /// leaving it at `AUTO`, which tints a native title bar with the
    /// wallpaper on Windows 11 22H2 and later (#7085).
    #[test]
    fn a_window_with_no_backdrop_opens_with_dwmsbt_none() {
        use windows::Win32::Graphics::Dwm::{DWMWA_SYSTEMBACKDROP_TYPE, DwmGetWindowAttribute};
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let hwnd = open_test_window(app.surface(), 7, None);
        let mut kind = -1i32;
        // SAFETY: an i32-sized attribute of the test's own window.
        let read = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &mut kind as *mut i32 as *mut _,
                std::mem::size_of::<i32>() as u32,
            )
        };
        // Before Windows 11 22H2 the attribute does not exist.
        if read.is_ok() {
            assert_eq!(kind, 1, "DWMSBT_NONE");
        }
    }

    /// F11 toggles the window the key went to, and only it: the main
    /// window while another of the app's is open, that other window, and
    /// in a dialog nothing (the key goes on to the app), not the dialog's
    /// disabled parent nor a sibling.
    #[test]
    fn f11_toggles_the_window_the_key_went_to() {
        check_f11(false);
    }

    /// The same with a menu whose full screen item has F11 too: it does not
    /// take the key the window's shortcut left to the app.
    #[test]
    fn f11_in_a_dialog_is_not_the_menus_either() {
        check_f11(true);
    }

    fn check_f11(menu: bool) {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        crate::app::install_shortcuts(&app);
        let surface = app.surface();
        if menu {
            use nsh_core::desktop::{Key, MenuRole, Shortcut};
            set_menu(
                surface,
                "View",
                MenuRole::ToggleFullScreen,
                Shortcut::key(Key::F(11)),
            );
        }
        let host = app.hwnd();
        let other = open_test_window(surface, 7, None);
        let parent = open_test_window(surface, 8, None);
        let dialog = open_test_window(surface, 9, Some(8));
        for hwnd in [host, other, parent, dialog] {
            // SAFETY: the test's own windows.
            let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        }
        let f11 = || crate::input::KeyEvent {
            vk: 0x7A,
            down: true,
            repeat: false,
            modifiers: Default::default(),
            scan: 0,
            extended: false,
            sys: false,
            translated: false,
            time: None,
        };
        let full = |hwnds: &[HWND]| -> Vec<bool> {
            hwnds
                .iter()
                .map(|&h| crate::window::is_full_screen(h))
                .collect()
        };
        let all = [host, other, parent, dialog];
        // In the main window (the surface's own root).
        let main_in = (crate::input::key(surface, f11()), full(&all));
        let main_out = (crate::input::key(surface, f11()), full(&all));
        // In another of the app's windows.
        let (other_in, other_out) = {
            let _input = enter(surface, 7).unwrap();
            let other_in = (crate::input::key(surface, f11()), full(&all));
            (other_in, (crate::input::key(surface, f11()), full(&all)))
        };
        // In a dialog, which cannot go full screen.
        let in_dialog = {
            let _input = enter(surface, 9).unwrap();
            let target = full_screen_target(surface, host);
            // Unhandled: it goes on to the app.
            (target, crate::input::key(surface, f11()), full(&all))
        };
        close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { DestroyWindow(host) };
        assert_eq!(main_in, (true, vec![true, false, false, false]));
        assert_eq!(main_out, (true, vec![false; 4]));
        assert_eq!(other_in, (true, vec![false, true, false, false]));
        assert_eq!(other_out, (true, vec![false; 4]));
        assert_eq!(in_dialog, (None, false, vec![false; 4]));
    }

    #[test]
    fn removing_a_modal_window_reenables_its_parent() {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let parent = open_test_window(surface, 7, None);
        let sibling = open_test_window(surface, 8, None);
        open_test_window(surface, 9, Some(7));
        // SAFETY: plain enabled-state queries on test windows.
        assert!(!unsafe { IsWindowEnabled(parent) }.as_bool());
        // SAFETY: plain enabled-state query.
        assert!(unsafe { IsWindowEnabled(sibling) }.as_bool());
        {
            let mut m = surface.mounter.borrow_mut();
            m.apply(surface, &nsh_core::MountItem::Remove { id: 9 });
            m.end_batch(surface);
        }
        // SAFETY: plain enabled-state query.
        let enabled = unsafe { IsWindowEnabled(parent) }.as_bool();
        close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
        assert!(enabled, "parent still disabled after modal root removed");
    }

    #[test]
    fn multiple_modals_keep_parent_disabled_until_the_last_one_closes() {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let parent = open_test_window(surface, 7, None);
        open_test_window(surface, 9, Some(7));
        open_test_window(surface, 10, Some(7));
        // SAFETY: plain enabled-state query on a test window.
        assert!(!unsafe { IsWindowEnabled(parent) }.as_bool());
        {
            let mut m = surface.mounter.borrow_mut();
            m.apply(surface, &nsh_core::MountItem::Remove { id: 9 });
            m.end_batch(surface);
        }
        // SAFETY: plain enabled-state query on a test window.
        let after_first = unsafe { IsWindowEnabled(parent) }.as_bool();
        assert!(
            !after_first,
            "parent must stay disabled while second modal remains open"
        );
        {
            let mut m = surface.mounter.borrow_mut();
            m.apply(surface, &nsh_core::MountItem::Remove { id: 10 });
            m.end_batch(surface);
        }
        // SAFETY: plain enabled-state query on a test window.
        let after_last = unsafe { IsWindowEnabled(parent) }.as_bool();
        close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
        assert!(
            after_last,
            "parent must be re-enabled once the last modal closes"
        );
    }

    #[test]
    fn removing_a_modal_preserves_preexisting_owner_disablement() {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let parent = open_test_window(surface, 7, None);
        let other = open_test_window(surface, 8, None);
        // Simulate an external modal dialog or component hold already disabling `parent`.
        // SAFETY: plain enable call on the test window.
        let _ = unsafe { EnableWindow(parent, false) };
        // SAFETY: plain enabled-state query on a test window.
        assert!(!unsafe { IsWindowEnabled(parent) }.as_bool());
        open_test_window(surface, 9, Some(7));
        {
            let mut mounter = surface.mounter.borrow_mut();
            mounter.apply(surface, &nsh_core::MountItem::Remove { id: 9 });
            mounter.end_batch(surface);
        }
        // SAFETY: plain enabled-state queries on test windows.
        let enabled = unsafe { IsWindowEnabled(parent) }.as_bool();
        // SAFETY: plain enabled-state query on a test window.
        assert!(unsafe { IsWindowEnabled(other) }.as_bool());
        close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
        assert!(
            !enabled,
            "removing NSH modal re-enabled its already-disabled owner"
        );
    }

    #[test]
    fn first_show_respects_hide_queued_during_drain() {
        use nsh_engine::MountSink as _;

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let a = open_test_window(surface, 7, None);
        let window = get(surface, 7).unwrap();
        assert!(!window.is_opened());
        surface.queue_for_test().submit(nsh_core::MountBatch {
            items: vec![nsh_core::MountItem::Command {
                id: 7,
                command: nsh_core::Command::Desktop(Box::new(DesktopCommand::Request(
                    WindowRequest::Hide,
                ))),
            }],
        });
        first_show(surface, &window);
        assert!(window.hidden.get(), "queued Hide must be processed");
        // SAFETY: plain style query on the test window before destruction.
        let visible = unsafe { GetWindowLongPtrW(a, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0 };
        close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
        assert!(!visible, "Hide processed during drain must not show window");
    }

    /// Maximizing waits for the layout, so it runs once the drain is over,
    /// and what is asked of a window after it runs after it.
    #[test]
    fn maximizing_waits_for_the_drain_and_keeps_the_order() {
        use nsh_engine::MountSink as _;

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let hwnd = open_test_window(surface, 7, None);
        first_show(surface, &get(surface, 7).unwrap());
        let raw = hwnd.0 as usize;
        let during = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let seen = during.clone();
        surface.set_error_handler(Box::new(move |_| {
            // SAFETY: a plain query on the live test window.
            let zoomed = unsafe { IsZoomed(HWND(raw as *mut _)) }.as_bool();
            seen.store(zoomed, std::sync::atomic::Ordering::SeqCst);
        }));
        let sink = surface.queue_for_test();
        let submit = |requests: Vec<WindowRequest>| {
            let command = |request| nsh_core::MountItem::Command {
                id: 7,
                command: nsh_core::Command::Desktop(Box::new(DesktopCommand::Request(request))),
            };
            sink.submit(nsh_core::MountBatch {
                items: requests.into_iter().map(command).collect(),
            });
            sink.report_error("probe");
            surface.drain();
        };
        submit(vec![WindowRequest::SetMode(WindowMode::Maximized)]);
        let during = during.load(std::sync::atomic::Ordering::SeqCst);
        // SAFETY: plain queries on the live test window, here and below.
        let after = unsafe { IsZoomed(hwnd) }.as_bool();
        submit(vec![WindowRequest::SetMode(WindowMode::Normal)]);
        submit(vec![
            WindowRequest::SetMode(WindowMode::Maximized),
            WindowRequest::SetMode(WindowMode::Normal),
        ]);
        let last = unsafe { IsZoomed(hwnd) }.as_bool();
        surface.set_error_handler(Box::new(|_| {}));
        close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
        assert!(!during, "not inside the drain");
        assert!(after, "it runs once the drain is over");
        assert!(!last, "the last mode asked for stays");
    }

    /// A settings change reads the system again: `pixelRatio()` stays the
    /// scale of the window the app shows, not the hidden host window's
    /// (#5849).
    #[test]
    fn a_settings_change_keeps_the_app_windows_pixel_ratio() {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let _ = open_test_window(surface, 7, None);
        let window = get(surface, 7).unwrap();
        let host = crate::window::dpi(app.hwnd()) as f32 / 96.0;
        let scale = host * 1.5;
        window
            .reported
            .set(Some(Size::new(Points(800.0), Points(600.0))));
        window.scale.set(scale);
        surface.window_environment();
        assert_eq!(surface.environment.get().pixel_ratio, scale);
        crate::system::host_environment_changed(surface);
        let after = surface.environment.get().pixel_ratio;
        close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
        assert_eq!(after, scale, "the host window's scale is {host}");
    }

    #[test]
    fn window_showing_returns_the_app_windows_hwnd_and_scale() {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let hwnd = open_test_window(surface, 7, None);
        let host_hwnd = surface.hwnd();
        let host_scale = surface.scale();
        let window_scale = if (host_scale - 1.25).abs() > 0.01 {
            1.25
        } else {
            2.0
        };
        set_test_scale(surface, 7, window_scale);

        let root = root_view(surface, 7).unwrap();
        let nested = NshView::new(8, ViewKind::Modal);
        nested.insert_before(&root, None);
        let main_child = NshView::new(9, ViewKind::Modal);
        main_child.insert_before(&surface.root, None);

        let root_window = window_showing(surface, &root);
        let nested_window = window_showing(surface, &nested);
        let main_window = window_showing(surface, &main_child);

        close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };

        assert_eq!(root_window, (hwnd, window_scale));
        assert_eq!(nested_window, (hwnd, window_scale));
        assert_eq!(main_window, (host_hwnd, host_scale));
        assert_ne!(hwnd, host_hwnd);
    }

    fn open_test_panel(surface: &Rc<Surface>, id: NodeId) -> HWND {
        open_panel(surface, id, true)
    }

    fn open_panel(surface: &Rc<Surface>, id: NodeId, focusable: bool) -> HWND {
        use nsh_core::{
            Command, MountItem,
            desktop::{WindowKind, WindowOptions},
        };
        let mut opts = OpenWindow::default();
        opts.options = WindowOptions::new(format!("panel-{id}"));
        opts.options.kind = WindowKind::Panel;
        opts.options.attributes = WindowAttributes::for_kind(WindowKind::Panel);
        opts.options.attributes.activate = Some(false);
        opts.options.attributes.focusable = Some(focusable);
        let mut m = surface.mounter.borrow_mut();
        for item in [
            MountItem::Create {
                id,
                kind: ViewKind::Modal,
            },
            MountItem::Insert {
                parent: ROOT_ID,
                child: id,
                before: None,
            },
            MountItem::Command {
                id,
                command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(Box::new(opts)))),
            },
        ] {
            m.apply(surface, &item);
        }
        m.end_batch(surface);
        hwnd_of(surface, id).unwrap()
    }

    #[test]
    fn focus_before_first_show_defers_until_first_frame() {
        use nsh_engine::MountSink as _;

        // Run on a dedicated thread so `run_in_background()` isolates thread-local
        // focus state from other unit tests.
        std::thread::spawn(|| {
            crate::window::run_in_background();
            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();

            let is_visible = |hwnd| {
                // SAFETY: plain style query on the test window before destruction.
                unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0 }
            };
            let is_focused = |hwnd| {
                // SAFETY: plain query on a live test window before destruction.
                if unsafe { IsWindowVisible(hwnd).as_bool() } {
                    crate::window::foreground() == hwnd
                } else {
                    crate::window::background_key() == Some(hwnd)
                }
            };

            // 1. Focus before first_show defers showing, then activates even an activate=false panel.
            let hwnd = open_test_panel(surface, 8);
            let window = get(surface, 8).unwrap();
            assert!(!window.is_opened());
            command(
                surface,
                8,
                None,
                &DesktopCommand::Request(WindowRequest::Focus),
            );
            assert!(
                !is_visible(hwnd),
                "Focus before first frame must not show early"
            );
            assert!(!is_focused(hwnd));
            first_show(surface, &window);
            assert!(window.is_opened());
            assert!(is_visible(hwnd), "first_show must show window once painted");
            assert!(
                is_focused(hwnd),
                "deferred Focus must activate an activate=false panel on first show"
            );

            // 2. Control: an activate=false panel without Focus shows without taking focus.
            let passive_hwnd = open_test_panel(surface, 9);
            let passive = get(surface, 9).unwrap();
            first_show(surface, &passive);
            assert!(is_visible(passive_hwnd));
            assert!(
                !is_focused(passive_hwnd),
                "activate=false panel without Focus must not take focus"
            );

            // 3. Focus queued during first_show's drain must stay deferred until after paint.
            let drain_hwnd = open_test_panel(surface, 10);
            let drain_window = get(surface, 10).unwrap();
            let sink = surface.queue_for_test();
            let visible_during_drain =
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            let focused_during_drain =
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            let probe_ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let ran_flag = probe_ran.clone();
            let vis_flag = visible_during_drain.clone();
            let foc_flag = focused_during_drain.clone();
            let raw_drain_hwnd = drain_hwnd.0 as isize;
            surface.set_error_handler(Box::new(move |_| {
                let hwnd = HWND(raw_drain_hwnd as *mut _);
                // SAFETY: plain style query on the live test window during drain.
                let vis = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0 };
                ran_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                vis_flag.store(vis, std::sync::atomic::Ordering::SeqCst);
                foc_flag.store(
                    crate::window::background_key() == Some(hwnd),
                    std::sync::atomic::Ordering::SeqCst,
                );
            }));
            sink.submit(nsh_core::MountBatch {
                items: vec![nsh_core::MountItem::Command {
                    id: 10,
                    command: nsh_core::Command::Desktop(Box::new(DesktopCommand::Request(
                        WindowRequest::Focus,
                    ))),
                }],
            });
            sink.report_error("probe-mid-drain");
            first_show(surface, &drain_window);
            surface.set_error_handler(Box::new(|_| {}));
            assert!(
                probe_ran.load(std::sync::atomic::Ordering::SeqCst),
                "mid-drain probe must run during surface.drain()"
            );
            assert!(
                !visible_during_drain.load(std::sync::atomic::Ordering::SeqCst),
                "Focus drained during first_show must not show window before paint"
            );
            assert!(
                !focused_during_drain.load(std::sync::atomic::Ordering::SeqCst),
                "Focus drained during first_show must not focus window before paint"
            );
            assert!(is_visible(drain_hwnd));
            assert!(
                is_focused(drain_hwnd),
                "Focus drained during first_show must activate after paint"
            );

            // 4. [Focus, Hide] queued during first_show's drain must never flash visible.
            let cancel_hwnd = open_test_panel(surface, 11);
            let cancel_window = get(surface, 11).unwrap();
            surface.queue_for_test().submit(nsh_core::MountBatch {
                items: vec![
                    nsh_core::MountItem::Command {
                        id: 11,
                        command: nsh_core::Command::Desktop(Box::new(DesktopCommand::Request(
                            WindowRequest::Focus,
                        ))),
                    },
                    nsh_core::MountItem::Command {
                        id: 11,
                        command: nsh_core::Command::Desktop(Box::new(DesktopCommand::Request(
                            WindowRequest::Hide,
                        ))),
                    },
                ],
            });
            first_show(surface, &cancel_window);
            assert!(
                !is_visible(cancel_hwnd),
                "Focus then Hide drained during first_show must not show window"
            );
            assert!(!is_focused(cancel_hwnd));
            assert!(
                cancel_window.swap.borrow().is_none(),
                "Focus then Hide drained during first_show must skip painting"
            );
            assert!(
                cancel_window.state.get().is_none_or(|s| !s.visible),
                "Focus drained before Hide must never report visible"
            );

            close_all(surface);
            // SAFETY: test app host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_press_in_a_window_that_is_not_focusable_leaves_the_keyboard_where_it_is() {
        use windows::Win32::UI::{
            Input::KeyboardAndMouse::{GetFocus, SetFocus},
            WindowsAndMessaging::{SendMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP},
        };

        // A thread of its own: the keyboard focus is the thread's.
        std::thread::spawn(|| {
            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();
            // A menu that has the keyboard and its submenu, which must not
            // take it: a press in the submenu would close the menu.
            let menu = open_panel(surface, 8, true);
            first_show(surface, &get(surface, 8).unwrap());
            let submenu = open_panel(surface, 9, false);
            first_show(surface, &get(surface, 9).unwrap());
            // SAFETY: plain calls on this thread's live test windows.
            let focused = unsafe {
                let _ = SetFocus(Some(menu));
                assert_eq!(GetFocus(), menu);
                let at = LPARAM((5 << 16) | 5);
                SendMessageW(
                    submenu,
                    WM_LBUTTONDOWN,
                    Some(WPARAM(0x0001)), // MK_LBUTTON
                    Some(at),
                );
                SendMessageW(submenu, WM_LBUTTONUP, Some(WPARAM(0)), Some(at));
                GetFocus()
            };

            close_all(surface);
            // SAFETY: test app host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
            assert_eq!(focused, menu);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn removed_window_root_does_not_open_an_orphan_window() {
        use nsh_core::{
            Command, MountItem, ViewKind,
            desktop::{DesktopCommand, OpenWindow, WindowAttributes, WindowKind, WindowOptions},
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let _main_hwnd = open_test_window(surface, 2, None);
        let _editor_hwnd = open_test_window(surface, 3, None);

        let make_open = || {
            let mut open_cmd = OpenWindow::default();
            open_cmd.options = WindowOptions::new("viewer");
            open_cmd.options.attributes = WindowAttributes::for_kind(WindowKind::Normal);
            open_cmd
        };

        // 1. Same-batch transient open + remove while unrelated windows remain live.
        {
            let mut mounter = surface.mounter.borrow_mut();
            for item in [
                MountItem::Create {
                    id: 7,
                    kind: ViewKind::Modal,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 7,
                    before: None,
                },
                MountItem::Remove { id: 7 },
                MountItem::Command {
                    id: 7,
                    command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(Box::new(
                        make_open(),
                    )))),
                },
            ] {
                mounter.apply(surface, &item);
            }
            mounter.end_batch(surface);
        }
        let after_transient = ids(surface);

        // 2. Normal open followed by Remove in the next batch destroys the HWND
        // cleanly while leaving the unrelated live windows intact.
        {
            let mut mounter = surface.mounter.borrow_mut();
            for item in [
                MountItem::Create {
                    id: 8,
                    kind: ViewKind::Modal,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 8,
                    before: None,
                },
                MountItem::Command {
                    id: 8,
                    command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(Box::new(
                        make_open(),
                    )))),
                },
            ] {
                mounter.apply(surface, &item);
            }
            mounter.end_batch(surface);
        }
        let opened_hwnd = hwnd_of(surface, 8);
        if let Some(hwnd) = opened_hwnd {
            let mut mounter = surface.mounter.borrow_mut();
            mounter.apply(surface, &MountItem::Remove { id: 8 });
            mounter.end_batch(surface);
            // SAFETY: query of the test window just destroyed.
            let still_live = unsafe { IsWindow(Some(hwnd)).as_bool() };
            assert!(!still_live, "Remove must destroy the opened HWND");
        } else {
            panic!("expected id 8 to open a window before Remove");
        }
        let after_close = ids(surface);

        close_all(surface);
        // SAFETY: the test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
        assert_eq!(
            after_transient,
            vec![2, 3],
            "removed dialog root must not open an orphan AppWindow"
        );
        assert_eq!(
            after_close,
            vec![2, 3],
            "closing viewer must preserve the two unrelated live windows"
        );
    }

    /// The application menu of `surface`: a File menu whose one item is
    /// Close, with Ctrl+W.
    fn set_file_menu(surface: &Rc<Surface>) {
        use nsh_core::desktop::{Key, MenuRole, Shortcut};
        let ctrl_w = Shortcut {
            ctrl: true,
            ..Shortcut::key(Key::Char('w'))
        };
        set_menu(surface, "File", MenuRole::Close, ctrl_w);
    }

    /// The application menu of `surface`: a menu `label` whose one item has
    /// `role` and `shortcut`.
    fn set_menu(
        surface: &Rc<Surface>,
        label: &str,
        role: nsh_core::desktop::MenuRole,
        shortcut: nsh_core::desktop::Shortcut,
    ) {
        use nsh_core::{
            desktop::{MenuAction, MenuItem},
            keymap::When,
        };
        let item = MenuItem::Action(MenuAction {
            id: 0,
            label: String::new(),
            shortcut: Some(shortcut),
            enabled: true,
            checked: None,
            role: Some(role),
            when: When::Auto,
            icon: None,
            symbol: None,
            destructive: false,
            subtitle: None,
        });
        let menu = MenuItem::Submenu {
            label: label.into(),
            enabled: true,
            items: vec![item],
            icon: None,
            symbol: None,
            inline: false,
        };
        crate::chrome::command(surface, &DesktopCommand::SetMenu(Some(vec![menu].into())));
    }

    /// The menu bar `hwnd` shows (null for none).
    fn menu_bar(hwnd: HWND) -> HMENU {
        // SAFETY: a plain query.
        unsafe { GetMenu(hwnd) }
    }

    /// Whether a `WM_CLOSE` waits in `hwnd`'s queue (taken out of it).
    fn close_posted(hwnd: HWND) -> bool {
        let mut msg = MSG::default();
        // SAFETY: a query of this thread's queue with a local out value.
        unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_CLOSE, WM_CLOSE, PM_REMOVE) }.as_bool()
    }

    /// The application menu is the menu bar of every normal window of the
    /// app's own (#3613), not only of the hidden host: windows that open
    /// later get it, each a menu of its own, dialogs none, and a window whose
    /// title bar is the app's none while it is.
    #[test]
    fn the_application_menu_is_the_bar_of_every_normal_window() {
        use nsh_core::MountItem;
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let first = open_test_window(surface, 2, None);
        let dialog = open_test_window(surface, 3, Some(2));
        let content = client_pixels(first);
        set_file_menu(surface);
        assert!(!menu_bar(first).is_invalid(), "a normal window shows it");
        assert!(menu_bar(dialog).is_invalid(), "a dialog shows none");
        assert_eq!(
            client_pixels(first),
            content,
            "a window not shown yet keeps the content size it opens with"
        );

        // Opened after the menu was set.
        let second = open_test_window(surface, 4, None);
        assert!(!menu_bar(second).is_invalid(), "a window opening shows it");
        assert_ne!(menu_bar(first), menu_bar(second), "each its own menu");

        // A title bar of the app's own has no menu bar; the system's again
        // shows it.
        let titled = |style| {
            let mut title_bar = TitleBarOptions::default();
            title_bar.style = style;
            let mut diff = WindowAttributes::default();
            diff.title_bar = Some(title_bar);
            crate::shell::apply(surface, first, &diff);
        };
        titled(TitleBarStyle::Hidden);
        assert!(menu_bar(first).is_invalid(), "hidden title bar");
        titled(TitleBarStyle::Default);
        assert!(!menu_bar(first).is_invalid(), "system title bar");

        // A window that goes takes its bar with it.
        {
            let mut m = surface.mounter.borrow_mut();
            m.apply(surface, &MountItem::Remove { id: 4 });
            m.end_batch(surface);
        }
        // SAFETY: a plain query of the test's window just destroyed.
        assert!(!unsafe { IsWindow(Some(second)) }.as_bool());
        assert!(!crate::chrome::bar_windows(surface).contains(&second));
        assert!(!menu_bar(first).is_invalid(), "the others keep theirs");

        // No menu: no bar anywhere.
        crate::chrome::command(surface, &DesktopCommand::SetMenu(None));
        assert!(menu_bar(first).is_invalid());
        assert!(crate::chrome::bar_windows(surface).is_empty());

        close_all(surface);
        // SAFETY: the test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    /// A role of the application menu acts on the window it was chosen in
    /// (#3613): its bar's Close closes that window, its shortcut the window
    /// the key was pressed in, never the hidden host.
    #[test]
    fn a_menu_role_acts_on_the_window_it_is_chosen_in() {
        use crate::input::Modifiers;
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let host = app.hwnd();
        let first = open_test_window(surface, 2, None);
        let second = open_test_window(surface, 3, None);
        set_file_menu(surface);
        for hwnd in [host, first, second] {
            close_posted(hwnd);
        }

        // File > Close in the second window's bar (its first command).
        // SAFETY: sent to the test's own window, on its thread.
        unsafe { SendMessageW(second, WM_COMMAND, Some(WPARAM(1)), Some(LPARAM(0))) };
        assert!(close_posted(second), "the window whose bar it is closes");
        assert!(!close_posted(first));
        assert!(!close_posted(host), "not the hidden host");
        assert_eq!(
            crate::window::shell(second).unwrap().close_command.take(),
            Some(crate::shell::SysClose::Menu),
            "the app hears a close press from the menu"
        );

        // Ctrl+W pressed in the first window.
        {
            let _root = enter(surface, 2).unwrap();
            let ctrl_w = KeyEvent {
                vk: 0x57,
                down: true,
                repeat: false,
                modifiers: Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
                scan: 0,
                extended: false,
                sys: false,
                translated: false,
                time: None,
            };
            assert!(crate::chrome::shortcut(surface, &ctrl_w));
        }
        assert!(
            close_posted(first),
            "the window the key was pressed in closes"
        );
        assert!(!close_posted(second));
        assert!(!close_posted(host), "not the hidden host");

        close_all(surface);
        // SAFETY: the test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    /// A dialog open from the first render is presented before the window
    /// of the app's own that holds it opens (its insertion comes first in
    /// the batch): it ends up in that window's tree, where its input goes,
    /// not under the surface's root.
    #[test]
    fn a_dialog_presented_before_its_window_opens_moves_into_it() {
        use nsh_core::{
            Command, ModalConfig, MountItem,
            desktop::{WindowKind, WindowOptions},
        };
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let dialog = ModalConfig {
            window: 7,
            ..Default::default()
        };
        let mut opts = OpenWindow::default();
        opts.options = WindowOptions::new("main");
        opts.options.kind = WindowKind::Normal;
        opts.options.attributes = WindowAttributes::for_kind(opts.options.kind);
        {
            let mut m = surface.mounter.borrow_mut();
            for item in [
                MountItem::Create {
                    id: 7,
                    kind: ViewKind::Modal,
                },
                MountItem::Create {
                    id: 20,
                    kind: ViewKind::Modal,
                },
                MountItem::ModalConfig {
                    id: 20,
                    config: dialog,
                },
                MountItem::Insert {
                    parent: 7,
                    child: 20,
                    before: None,
                },
                MountItem::ModalConfig {
                    id: 7,
                    config: ModalConfig::default(),
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 7,
                    before: None,
                },
                MountItem::Command {
                    id: 7,
                    command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(Box::new(opts)))),
                },
            ] {
                m.apply(surface, &item);
            }
            m.end_batch(surface);
        }
        let window = root_view(surface, 7);
        let parent = surface
            .mounter
            .borrow()
            .views
            .get(20)
            .and_then(|dialog| dialog.parent_view());
        close_all(surface);
        // SAFETY: the test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
        assert!(window.is_some(), "the window opened");
        assert_eq!(parent, window, "the dialog is in the window's tree");
    }

    /// The keys scroll the scroll view under the pointer in a window of the
    /// app's own, whose tree a pick from the surface's root does not reach.
    #[test]
    fn the_keys_scroll_a_scroll_view_in_a_window_of_the_apps_own() {
        use nsh_core::{MountItem, geometry::size};
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        open_test_window(surface, 7, None);
        {
            let mut m = surface.mounter.borrow_mut();
            for item in [
                MountItem::Frame {
                    id: 7,
                    frame: crate::geom::rect(0.0, 0.0, 400.0, 300.0),
                },
                MountItem::Create {
                    id: 20,
                    kind: ViewKind::Scroll,
                },
                MountItem::Insert {
                    parent: 7,
                    child: 20,
                    before: None,
                },
                MountItem::Frame {
                    id: 20,
                    frame: crate::geom::rect(0.0, 0.0, 400.0, 300.0),
                },
                MountItem::ScrollContent {
                    id: 20,
                    size: size(Points(400.0), Points(2000.0)),
                },
            ] {
                m.apply(surface, &item);
            }
            m.end_batch(surface);
        }
        let end = crate::input::KeyEvent {
            vk: windows::Win32::UI::Input::KeyboardAndMouse::VK_END.0,
            down: true,
            repeat: false,
            modifiers: Default::default(),
            scan: 0,
            extended: false,
            sys: false,
            translated: false,
            time: None,
        };
        let scrolled = {
            let _input = enter(surface, 7);
            crate::scroll::key(surface, &end, 200.0, 150.0)
        };
        close_all(surface);
        // SAFETY: the test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
        assert!(scrolled, "End found no scroll view in the window");
    }

    /// Minimizing an `AppWindow` releases its swap chain on `WM_SIZE(SIZE_MINIMIZED)`,
    /// and restoring via `ShowWindow(SW_RESTORE)` synchronously recreates the swap
    /// chain and presents a frame inside `WM_SIZE(SIZE_RESTORED)` before any
    /// asynchronous `WM_PAINT` is pumped.
    #[test]
    fn minimized_app_window_releases_swap_and_restores_synchronously_in_wm_size() {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, SW_MINIMIZE, SW_RESTORE,
            SW_SHOWNOACTIVATE, TranslateMessage,
        };

        if crate::gfx::get().is_err() {
            return;
        }
        let pump = || {
            let mut msg = MSG::default();
            // SAFETY: pumps this thread's test messages.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let id: NodeId = 41;
        let view = NshView::new(id, ViewKind::Modal);
        let attributes = WindowAttributes::default();
        let hwnd = crate::window::create_app_window(
            surface,
            id,
            WindowKind::Normal,
            &attributes,
            None,
            false,
        )
        .unwrap();
        let window = Rc::new(AppWindow {
            id,
            name: String::new(),
            hwnd,
            view,
            owner: None,
            modal: false,
            composition: None,
            web: RefCell::default(),
            placed: RefCell::default(),
            composed: RefCell::default(),
            swap: RefCell::new(None),
            target_scale: Cell::new(0.0),
            pixels: Cell::new((320, 240)),
            scale: Cell::new(1.0),
            prepared_size: Cell::new(None),
            invalid: Cell::new(false),
            painting: Cell::new(false),
            pending_release: Cell::new(false),
            retry_count: Cell::new(0),
            retry_armed: Cell::new(false),
            damage: crate::surface::Damage::new_full(id),
            positioned: Cell::new(true),
            reported: Cell::new(None),
            show_state: Cell::new(ShowState::Opened),
            closed: Cell::new(false),
            hidden: Cell::new(false),
            state: Cell::new(None),
        });
        surface.windows.borrow_mut().push(window.clone());

        // SAFETY: show and position the test window on screen without activation.
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                120,
                120,
                320,
                240,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        pump();
        paint(surface, &window);
        assert!(
            window.swap.borrow().is_some(),
            "visible app window must allocate its swap chain"
        );

        // Minimize -> `WM_SIZE(SIZE_MINIMIZED)` releases the swap chain.
        // SAFETY: the test's own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        }
        pump();
        assert!(
            window.swap.borrow().is_none(),
            "minimizing app window must release its swap chain"
        );

        // Restore via `SW_RESTORE` (dispatches `WM_SIZE(SIZE_RESTORED)`
        // synchronously, without sending `WM_SHOWWINDOW`). Check BEFORE
        // pumping `WM_PAINT` that the swap chain is already recreated and has
        // presented a frame.
        // SAFETY: the test's own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        assert!(
            window
                .swap
                .borrow()
                .as_ref()
                .is_some_and(|chain| chain.shows_a_frame()),
            "SW_RESTORE must recreate swap chain and present synchronously inside WM_SIZE before WM_PAINT"
        );

        close_all(surface);
        // SAFETY: the test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    /// Runs `act`, and gives the swap chain that shows a frame each time
    /// `hwnd` is about to show meanwhile (`WM_SHOWWINDOW`, sent before it is
    /// visible).
    pub(crate) fn as_it_shows(
        hwnd: HWND,
        drawn: impl Fn() -> Option<usize>,
        act: impl FnOnce(),
    ) -> Vec<Option<usize>> {
        use windows::Win32::UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::WM_SHOWWINDOW,
        };

        const ID: usize = 7442;
        struct Seen<'a> {
            drawn: &'a dyn Fn() -> Option<usize>,
            answers: RefCell<Vec<Option<usize>>>,
        }
        unsafe extern "system" fn proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
            _: usize,
            seen: usize,
        ) -> LRESULT {
            if msg == WM_SHOWWINDOW && wparam.0 != 0 {
                // SAFETY: `as_it_shows` keeps it until it removes this.
                let seen = unsafe { &*(seen as *const Seen<'_>) };
                let drawn = (seen.drawn)();
                seen.answers.borrow_mut().push(drawn);
            }
            // SAFETY: the rest of the chain.
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }

        let seen = Seen {
            drawn: &drawn,
            answers: RefCell::default(),
        };
        // SAFETY: a window of this thread; `seen` outlives the subclass.
        unsafe {
            assert!(SetWindowSubclass(hwnd, Some(proc), ID, &raw const seen as usize).as_bool());
            act();
            let _ = RemoveWindowSubclass(hwnd, Some(proc), ID);
        }
        seen.answers.into_inner()
    }

    /// Hiding a window drops its swap chain: `show()` and `focus()` draw a
    /// frame before it is visible again, so it never shows empty (#7442).
    #[test]
    fn a_hidden_app_window_is_drawn_before_it_shows_again() {
        if crate::gfx::get().is_err() {
            return;
        }
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let hwnd = open_test_window(surface, 7, None);
        let window = get(surface, 7).unwrap();
        window.show_state.set(ShowState::Opened);
        let request = |request| {
            command(surface, 7, None, &DesktopCommand::Request(request));
        };
        let drawn = || {
            window
                .swap
                .borrow()
                .as_ref()
                .filter(|chain| chain.shows_a_frame())
                .map(|chain| chain.raw_ptr())
        };
        request(WindowRequest::Show);
        assert!(drawn().is_some(), "shown at first");
        for reveal in [WindowRequest::Show, WindowRequest::Focus] {
            request(WindowRequest::Hide);
            assert!(window.swap.borrow().is_none(), "hidden, it keeps none");
            let name = format!("{reveal:?}");
            let seen = as_it_shows(hwnd, drawn, || request(reveal));
            assert_eq!(seen.len(), 1, "{name}");
            assert!(seen[0].is_some(), "{name}: it shows with no frame");
            assert_eq!(drawn(), seen[0], "{name}: the frame drawn first stays");
        }
        close_all(surface);
        // SAFETY: the test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    /// A window without a frame (or see-through) has a client area while
    /// minimized, its icon's: the root stays laid out at the size it had,
    /// for the first frame of the restore to show (#7294).
    #[test]
    fn minimized_app_window_keeps_its_last_layout() {
        use nsh_core::desktop::WindowFrameStyle;
        use windows::Win32::UI::WindowsAndMessaging::{
            SW_MINIMIZE, SW_RESTORE, SW_SHOWNOACTIVATE, SendMessageW,
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let id: NodeId = 42;
        let hwnd = open_test_window(surface, id, None);
        let window = get(surface, id).unwrap();
        let mut attributes = WindowAttributes::default();
        attributes.frame = Some(WindowFrameStyle::None);
        crate::shell::apply(surface, hwnd, &attributes);
        // SAFETY: the test's own window.
        let show = |command| unsafe {
            let _ = ShowWindow(hwnd, command);
        };
        show(SW_SHOWNOACTIVATE);
        let layout = || {
            (
                window.pixels.get(),
                window.reported.get(),
                window.view.state().frame,
                surface.environment.get().window,
            )
        };
        let pixels = client_pixels(hwnd);
        let shown = layout();
        assert_eq!(shown.0, pixels);

        for round in 0..2 {
            show(SW_MINIMIZE);
            let icon = client_pixels(hwnd);
            assert!(
                icon.0 > 0 && icon.1 > 0 && icon != pixels,
                "a minimized client area of its own, not {icon:?}"
            );
            assert_eq!(layout(), shown, "minimized, round {round}");
            // As a change of scale or display does meanwhile.
            resized(surface, &window);
            assert_eq!(layout(), shown, "resized while minimized");
            // A drag it was minimized in ends.
            // SAFETY: the test's own window, on its thread.
            unsafe { SendMessageW(hwnd, WM_EXITSIZEMOVE, None, None) };
            assert!(window.swap.borrow().is_none(), "drawn while minimized");
            show(SW_RESTORE);
            assert_eq!(client_pixels(hwnd), pixels);
            assert_eq!(layout(), shown, "restored, round {round}");
        }

        close_all(surface);
        // SAFETY: the test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn dialog_owner_prefers_focused_visible_app_window_and_embedded_host() {
        use nsh_core::desktop::WindowState;
        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow};

        std::thread::spawn(|| {
            let set_focused = |surface: &Surface, id: NodeId, focused: bool| {
                let w = get(surface, id).expect("test app window");
                let mut state = WindowState::default();
                state.focused = focused;
                w.state.set(Some(state));
            };

            // 1. Standalone app: hidden host + multiple app windows.
            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();
            let host = surface.hwnd();
            // SAFETY: the test's own window.
            let _ = unsafe { ShowWindow(host, SW_HIDE) };

            let hwnd_a = open_test_window(surface, 70, None);
            let hwnd_b = open_test_window(surface, 71, None);

            // Hidden host + hidden app windows -> ownerless (`None`).
            assert_eq!(crate::presenting::window_for(surface), None);

            // Show both app windows: focused visible app window wins.
            // SAFETY: the test's own windows.
            unsafe {
                let _ = ShowWindow(hwnd_a, SW_SHOWNOACTIVATE);
                let _ = ShowWindow(hwnd_b, SW_SHOWNOACTIVATE);
            }
            set_focused(surface, 71, true);
            assert_eq!(crate::presenting::window_for(surface), Some(hwnd_b));

            // Hiding the focused window falls back to the remaining visible app window.
            // SAFETY: the test's own window.
            let _ = unsafe { ShowWindow(hwnd_b, SW_HIDE) };
            assert_eq!(crate::presenting::window_for(surface), Some(hwnd_a));

            close_all(surface);
            // SAFETY: the test app host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };

            // 2. Embedded app: child surface hosted inside a real top-level parent HWND.
            let outer = crate::app::AppView::new(None, Default::default()).unwrap();
            let parent = outer.hwnd();
            let embedded = crate::app::AppView::new(Some(parent), Default::default()).unwrap();
            let emb_surface = embedded.surface();
            let child = emb_surface.hwnd();
            assert_ne!(
                child, parent,
                "embedded surface must have its own child HWND"
            );

            // Show the top-level parent and open an unfocused secondary app window.
            // SAFETY: the test's own windows.
            let sec = open_test_window(emb_surface, 72, None);
            unsafe {
                let _ = ShowWindow(parent, SW_SHOWNOACTIVATE);
                let _ = ShowWindow(sec, SW_SHOWNOACTIVATE);
            }
            // Unfocused secondary window yields to the embedded host's top-level
            // ancestor (`parent`, NOT the child `surface.hwnd()`).
            assert_eq!(crate::presenting::window_for(emb_surface), Some(parent));
            assert_ne!(crate::presenting::window_for(emb_surface), Some(child));

            // Focused visible secondary window wins over the embedded host parent.
            set_focused(emb_surface, 72, true);
            assert_eq!(crate::presenting::window_for(emb_surface), Some(sec));

            // Closing the secondary window returns to the top-level parent HWND.
            close_all(emb_surface);
            assert_eq!(crate::presenting::window_for(emb_surface), Some(parent));

            // SAFETY: destroy child before top-level parent.
            unsafe {
                let _ = DestroyWindow(child);
                let _ = DestroyWindow(parent);
            }
        })
        .join()
        .expect("isolated dialog owner test thread panicked");
    }

    #[test]
    fn device_loss_on_resize_and_target_recovers_main_and_app_window() {
        use windows::Win32::{
            Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED,
            UI::WindowsAndMessaging::{
                DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, SW_SHOWNOACTIVATE, ShowWindow,
                TranslateMessage,
            },
        };

        if crate::gfx::get().is_err() {
            return;
        }
        let pump = || {
            let mut msg = MSG::default();
            // SAFETY: dispatching messages from this thread's queue.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let main_hwnd = surface.hwnd();
        let sec_hwnd = open_test_window(surface, 95, None);
        let sec = get(surface, 95).expect("secondary app window");
        sec.show_state.set(ShowState::Opened);
        sec.positioned.set(true);
        sec.pixels.set((220, 150));

        // SAFETY: showing our test windows without stealing focus.
        unsafe {
            let _ = ShowWindow(main_hwnd, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(sec_hwnd, SW_SHOWNOACTIVATE);
        }
        surface.invalidate();
        invalidate(&sec);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while (surface.swap.borrow().is_none() || sec.swap.borrow().is_none())
            && std::time::Instant::now() < deadline
        {
            pump();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(surface.swap.borrow().is_some());
        assert!(sec.swap.borrow().is_some());

        // A window recovered once it shows a frame of a swap chain made on a
        // device newer than `since`. Not by the swap chain's address: the new
        // one can get the address of the one the device loss released.
        let recovered = |swap: &RefCell<Option<crate::gfx::SwapChain>>, since: u64| {
            swap.borrow()
                .as_ref()
                .is_some_and(|s| s.generation() != since && s.shows_a_frame())
        };

        // 1. Device loss during `ResizeBuffers` on the main window resets `gfx`
        // and recovers both main and secondary windows.
        let gen_before = crate::gfx::generation();
        surface.invalidate();
        crate::gfx::fail_next_resize(DXGI_ERROR_DEVICE_REMOVED);
        surface.paint();
        assert_ne!(crate::gfx::generation(), gen_before);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while (!recovered(&surface.swap, gen_before) || !recovered(&sec.swap, gen_before))
            && std::time::Instant::now() < deadline
        {
            pump();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(recovered(&surface.swap, gen_before));
        assert!(recovered(&sec.swap, gen_before));

        // 2. Device loss during `GetBuffer` (`target()`) on secondary AppWindow
        // also resets `gfx` and recovers both windows.
        let wait_ready = || {
            let dl = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while std::time::Instant::now() < dl {
                if sec.swap.borrow().as_ref().is_some_and(|s| s.wait_ready()) {
                    return;
                }
                pump();
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        wait_ready();
        let gen_before = crate::gfx::generation();
        crate::gfx::fail_next_target(DXGI_ERROR_DEVICE_REMOVED);
        paint(surface, &sec);
        assert_ne!(crate::gfx::generation(), gen_before);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !recovered(&sec.swap, gen_before) && std::time::Instant::now() < deadline {
            pump();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(recovered(&sec.swap, gen_before));

        close_all(surface);
        // SAFETY: destroying the test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn device_loss_across_two_windows_stops_after_retry_budget() {
        use windows::Win32::{
            Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED,
            UI::WindowsAndMessaging::{
                DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, SW_SHOWNOACTIVATE, ShowWindow,
                TranslateMessage,
            },
        };

        if crate::gfx::get().is_err() {
            return;
        }
        let pump_for = |ms: u64| {
            let until = std::time::Instant::now() + std::time::Duration::from_millis(ms);
            while std::time::Instant::now() < until {
                let mut msg = MSG::default();
                // SAFETY: dispatching messages from this thread's queue.
                unsafe {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let main_hwnd = surface.hwnd();
        let sec_hwnd = open_test_window(surface, 98, None);
        let sec = get(surface, 98).expect("secondary app window");
        sec.show_state.set(ShowState::Opened);
        sec.positioned.set(true);
        sec.pixels.set((220, 150));
        let third_hwnd = open_test_window(surface, 99, None);
        let third = get(surface, 99).expect("third app window");
        third.show_state.set(ShowState::Opened);
        third.positioned.set(true);
        third.pixels.set((180, 120));
        // SAFETY: showing our test windows without stealing focus.
        unsafe {
            let _ = ShowWindow(main_hwnd, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(sec_hwnd, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(third_hwnd, SW_SHOWNOACTIVATE);
        }
        surface.invalidate();
        pump_for(300);

        // Every draw loses the device: each window's failure invalidates the
        // others, which must not refill their retry budgets.
        crate::gfx::fail_every_target(Some(DXGI_ERROR_DEVICE_REMOVED));
        let gen_start = crate::gfx::generation();
        let (refilled_start, by_loss_start) = crate::surface::budgets_refilled();
        surface.invalidate();
        // Retries have stopped once no device is lost for well over the
        // longest retry delay.
        let longest = crate::surface::RETRY_DELAYS_MS.iter().max().copied();
        let quiet = std::time::Duration::from_millis(2 * u64::from(longest.unwrap_or(0)) + 1_000);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut last_gen = gen_start;
        let mut last_loss = std::time::Instant::now();
        while last_loss.elapsed() < quiet {
            assert!(
                std::time::Instant::now() < deadline,
                "retries must stop once budgets are spent"
            );
            pump_for(10);
            if crate::gfx::generation() != last_gen {
                last_gen = crate::gfx::generation();
                last_loss = std::time::Instant::now();
            }
        }
        let losses = last_gen.wrapping_sub(gen_start);
        let (refilled, by_loss) = crate::surface::budgets_refilled();
        let refilled = u64::from(refilled - refilled_start);
        let budget = crate::surface::RETRY_DELAYS_MS.len() as u64;
        eprintln!(
            "device losses: {losses}, spent budgets refilled by new damage: {refilled} \
             (budget {budget} per window)"
        );
        assert_eq!(
            by_loss, by_loss_start,
            "a device loss must not refill another window's retry budget"
        );
        // A budget is spent by `budget + 1` failed draws: `budget` retries
        // after the first. Only new damage gives a spent budget back, and
        // the test cannot keep it all away: the tests on other threads open,
        // activate and close windows, which can activate or deactivate these
        // (`WM_ACTIVATEAPP`), and the app's lifecycle changing draws every
        // window again.
        assert!(losses <= (budget + 1) * (3 + refilled));
        for w in [&sec, &third] {
            assert!(!w.retry_armed.get());
            assert!(crate::surface::retry_exhausted(&w.retry_count));
        }

        // The device works again: new damage gets a fresh budget and every
        // window shows a frame.
        crate::gfx::fail_every_target(None);
        surface.invalidate();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let shown = |w: &AppWindow| w.swap.borrow().as_ref().is_some_and(|s| s.shows_a_frame());
        while !(surface
            .swap
            .borrow()
            .as_ref()
            .is_some_and(|s| s.shows_a_frame())
            && shown(&sec)
            && shown(&third))
            && std::time::Instant::now() < deadline
        {
            pump_for(10);
        }
        assert!(
            surface
                .swap
                .borrow()
                .as_ref()
                .is_some_and(|s| s.shows_a_frame())
        );
        assert!(shown(&sec));
        assert!(shown(&third));
        assert_eq!(sec.retry_count.get(), 0);
        assert_eq!(third.retry_count.get(), 0);

        close_all(surface);
        // SAFETY: destroying the test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn window_frame_releases_swap_borrow_before_items_placed() {
        use std::rc::Weak;

        use windows::Win32::UI::WindowsAndMessaging::{SW_SHOWNOACTIVATE, ShowWindow};

        struct ProbeHosted {
            window: Weak<AppWindow>,
            swap_unborrowed: Rc<Cell<Option<bool>>>,
        }
        impl crate::view::Hosted for ProbeHosted {
            fn draw(&self, _cx: &mut crate::render::DrawCx<'_>, _size: (f32, f32)) {}
            fn placed(&self, _rect: Option<RECT>) {
                let unborrowed = self
                    .window
                    .upgrade()
                    .is_some_and(|w| w.swap.try_borrow_mut().is_ok());
                self.swap_unborrowed.set(Some(unborrowed));
            }
        }

        if crate::gfx::get().is_err() {
            return;
        }
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let sec_hwnd = open_test_window(surface, 96, None);
        let sec = get(surface, 96).expect("test app window");
        sec.show_state.set(ShowState::Opened);
        sec.positioned.set(true);
        sec.pixels.set((200, 140));
        sec.view.state_mut().frame = Bounds::new(
            nsh_core::Point::new(Points(0.0), Points(0.0)),
            Size::new(Points(200.0), Points(140.0)),
        );

        let swap_unborrowed = Rc::new(Cell::new(None));
        let host = NshView::new(97, ViewKind::View);
        host.insert_before(&sec.view, None);
        host.state_mut().frame = Bounds::new(
            nsh_core::Point::new(Points(10.0), Points(10.0)),
            Size::new(Points(60.0), Points(40.0)),
        );
        host.state_mut().natives.push(crate::view::Native {
            item: Rc::new(ProbeHosted {
                window: Rc::downgrade(&sec),
                swap_unborrowed: swap_unborrowed.clone(),
            }),
            rect: Bounds::new(
                nsh_core::Point::new(Points(0.0), Points(0.0)),
                Size::new(Points(60.0), Points(40.0)),
            ),
        });

        // SAFETY: show test window without stealing focus.
        let _ = unsafe { ShowWindow(sec_hwnd, SW_SHOWNOACTIVATE) };
        if let Some(chain) = sec.swap.borrow().as_ref() {
            let _ = chain.wait_ready();
        }
        sec.damage.whole();
        paint(surface, &sec);
        assert_eq!(
            swap_unborrowed.get(),
            Some(true),
            "window_frame must drop its swap borrow before calling items_placed"
        );

        close_all(surface);
        // SAFETY: destroying the test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn focus_respects_per_window_modal_scope_and_visibility() {
        use nsh_core::InputConfig;
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();

        // Main window: one input behind a modal, one inside the modal.
        let behind = NshView::new(100, ViewKind::Input);
        behind.insert_before(&surface.root, None);
        crate::text_input::create(surface, &behind);
        crate::text_input::config(surface, &behind, &InputConfig::default());

        let modal = NshView::new(101, ViewKind::Modal);
        let inside_modal = NshView::new(102, ViewKind::Input);
        inside_modal.insert_before(&modal, None);
        crate::text_input::create(surface, &inside_modal);
        crate::text_input::config(surface, &inside_modal, &InputConfig::default());
        crate::navigation::present(surface, &modal);

        // Programmatic focus on a field behind the main window modal must be rejected.
        crate::text_input::focus(&behind);
        assert_eq!(
            crate::text_input::focused(surface),
            None,
            "field behind active modal must not take focus"
        );

        // Focus inside the modal succeeds.
        crate::text_input::focus(&inside_modal);
        assert_eq!(
            crate::text_input::focused(surface),
            Some(inside_modal.clone())
        );

        // A hidden field must not steal focus.
        let hidden = NshView::new(103, ViewKind::Input);
        hidden.insert_before(&modal, None);
        crate::text_input::create(surface, &hidden);
        crate::text_input::config(surface, &hidden, &InputConfig::default());
        hidden.state_mut().style.hidden = true;
        crate::text_input::focus(&hidden);
        assert_eq!(
            crate::text_input::focused(surface),
            Some(inside_modal.clone()),
            "hidden field must not steal focus"
        );

        // An input in a separate AppWindow with no modal of its own CAN take focus even
        // while the main window has an active modal and remains the input root.
        let win_root = NshView::new(104, ViewKind::Modal);
        win_root.set_invalidate(Rc::new(|_| {}));
        let hwnd = crate::window::create_app_window(
            surface,
            104,
            WindowKind::Normal,
            &WindowAttributes::default(),
            None,
            false,
        )
        .unwrap();
        surface.windows.borrow_mut().push(Rc::new(AppWindow {
            id: 104,
            name: String::new(),
            hwnd,
            view: win_root.clone(),
            owner: None,
            modal: false,
            composition: None,
            web: RefCell::default(),
            placed: RefCell::default(),
            composed: RefCell::default(),
            swap: RefCell::new(None),
            target_scale: Cell::new(0.0),
            pixels: Cell::new((0, 0)),
            scale: Cell::new(1.0),
            prepared_size: Cell::new(None),
            invalid: Cell::new(false),
            painting: Cell::new(false),
            pending_release: Cell::new(false),
            retry_count: Cell::new(0),
            retry_armed: Cell::new(false),
            damage: crate::surface::Damage::new_full(104),
            positioned: Cell::new(true),
            reported: Cell::new(None),
            show_state: Cell::new(ShowState::Waiting { focus: false }),
            closed: Cell::new(false),
            hidden: Cell::new(false),
            state: Cell::new(None),
        }));
        let other_input = NshView::new(105, ViewKind::Input);
        other_input.insert_before(&win_root, None);
        crate::text_input::create(surface, &other_input);
        crate::text_input::config(surface, &other_input, &InputConfig::default());
        crate::text_input::focus(&other_input);
        assert_eq!(
            crate::text_input::focused(surface),
            Some(other_input),
            "field in an unblocked AppWindow must take focus despite main-window modal"
        );

        crate::text_input::stopped(surface);
        // SAFETY: the test's own window.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        surface.windows.borrow_mut().clear();
    }

    #[test]
    fn multi_window_text_input_focus_is_scoped_to_active_window() {
        use nsh_core::InputConfig;
        use windows::Win32::UI::{
            Input::{
                Ime::{ImmGetContext, ImmReleaseContext},
                KeyboardAndMouse::{VK_APPS, VK_BACK, VK_RETURN},
            },
            WindowsAndMessaging::WM_IME_STARTCOMPOSITION,
        };

        let key_event = |vk: u16| crate::input::KeyEvent {
            vk,
            down: true,
            repeat: false,
            modifiers: Default::default(),
            scan: 0,
            extended: false,
            sys: false,
            translated: false,
            time: None,
        };
        let has_ime = |hwnd: HWND| -> bool {
            // SAFETY: checks whether `hwnd` currently holds an associated IMC.
            unsafe {
                let himc = ImmGetContext(hwnd);
                if himc.is_invalid() {
                    return false;
                }
                let _ = ImmReleaseContext(hwnd, himc);
                true
            }
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let host = surface.hwnd();
        let (hwnd_a, root_a) = make_test_window(surface, 50);
        let (hwnd_b, _root_b) = make_test_window(surface, 51);

        let input_a = NshView::new(52, ViewKind::Input);
        input_a.insert_before(&root_a, None);
        crate::text_input::create(surface, &input_a);
        crate::text_input::config(surface, &input_a, &InputConfig::default());

        // Focus input_a inside active Window A.
        crate::text_input::window_focus_for(surface, 50, true);
        crate::text_input::focus(&input_a);
        assert!(has_ime(hwnd_a), "active Window A must attach IME");
        assert!(has_ime(host), "host must attach IME for Window A");
        assert!(!has_ime(hwnd_b), "inactive Window B must not attach IME");
        {
            let _root = enter(surface, 50);
            crate::text_input::char_input(surface, "hi");
        }
        assert_eq!(
            crate::text_input::accessible_value(&input_a).map(|v| v.text),
            Some("hi".to_string())
        );

        // Switch Win32 focus to Window B (e.g. Alt+Tab or titlebar click).
        crate::text_input::window_focus_for(surface, 50, false);
        crate::text_input::window_focus_for(surface, 51, true);
        assert!(
            !has_ime(hwnd_a) && !has_ime(hwnd_b) && !has_ime(host),
            "switching focus to Window B must detach IME from background Window A"
        );

        // Keys, characters, IME, and context menu in Window B must not reach Window A's input.
        {
            let _root = enter(surface, 51);
            crate::text_input::char_input(surface, "leak");
            assert!(
                !crate::text_input::key(surface, &key_event(VK_BACK.0)),
                "Backspace in Window B must not hit Window A's input"
            );
            assert!(
                !crate::text_input::key(surface, &key_event(VK_RETURN.0)),
                "Return in Window B must not submit Window A's input"
            );
            assert!(
                crate::text_input::ime(
                    surface,
                    hwnd_b,
                    WM_IME_STARTCOMPOSITION,
                    WPARAM(0),
                    LPARAM(0)
                )
                .is_none(),
                "IME messages on Window B must not route to Window A's input"
            );
            assert!(
                !crate::keyboard::context_menu(surface, &key_event(VK_APPS.0)),
                "context menu key in Window B must not open Window A's field menu"
            );
        }
        assert_eq!(
            crate::text_input::accessible_value(&input_a).map(|v| v.text),
            Some("hi".to_string()),
            "Window B input must leave Window A's text untouched"
        );

        // Switching focus back to Window A re-attaches IME and resumes editing.
        crate::text_input::window_focus_for(surface, 51, false);
        crate::text_input::window_focus_for(surface, 50, true);
        assert!(has_ime(hwnd_a) && has_ime(host));
        assert!(!has_ime(hwnd_b));

        // A stale WM_KILLFOCUS from Window B must not deactivate Window A.
        crate::text_input::window_focus_for(surface, 51, false);
        assert!(has_ime(hwnd_a) && has_ime(host));
        {
            let _root = enter(surface, 50);
            crate::text_input::char_input(surface, "!");
        }
        assert_eq!(
            crate::text_input::accessible_value(&input_a).map(|v| v.text),
            Some("hi!".to_string())
        );

        crate::text_input::stopped(surface);
        // SAFETY: the test's own windows.
        unsafe {
            let _ = DestroyWindow(hwnd_a);
            let _ = DestroyWindow(hwnd_b);
        }
        surface.windows.borrow_mut().clear();
    }

    #[test]
    fn cross_window_armed_char_does_not_block_target_window_input() {
        use nsh_core::{EventKind, InputConfig};
        use windows::Win32::UI::Input::KeyboardAndMouse::{VK_BACK, VK_RETURN};

        let key_event = |vk: u16| crate::input::KeyEvent {
            vk,
            down: true,
            repeat: false,
            modifiers: Default::default(),
            scan: 0,
            extended: false,
            sys: false,
            translated: false,
            time: None,
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.record_events();
        let (hwnd_a, _root_a) = make_test_window(surface, 70);
        let (hwnd_b, root_b) = make_test_window(surface, 71);

        let input_b = NshView::new(72, ViewKind::Input);
        input_b
            .state_mut()
            .events
            .set(EventKind::SubmitEditing, true);
        input_b.insert_before(&root_b, None);
        crate::text_input::create(surface, &input_b);
        crate::text_input::config(surface, &input_b, &InputConfig::default());

        // Arm the focus fence while behind the engine (as a shortcut in Window A
        // opening Window B does) and queue a character from Window A before focus settles.
        crate::text_input::arm_behind_for_test(surface);
        {
            let _root = enter(surface, 70);
            crate::text_input::char_input(surface, "a");
        }
        assert!(crate::text_input::has_pending(surface));

        // Engine catches up and focuses Window B's input: Window A's stale char
        // must be dropped rather than head-of-line blocking Window B.
        crate::text_input::clear_behind_for_test(surface);
        crate::text_input::window_focus_for(surface, 71, true);
        crate::text_input::focus(&input_b);
        crate::text_input::engine_caught_up(surface);
        assert!(
            !crate::text_input::has_pending(surface),
            "stale Window A char must not remain stuck at the head of pending"
        );
        assert!(
            !crate::text_input::is_armed(surface),
            "focus fence must disarm once Window B's input settles"
        );

        // Subsequent typing, Backspace, and Return in Window B must all work immediately.
        {
            let _root = enter(surface, 71);
            crate::text_input::char_input(surface, "ok");
            assert!(crate::input::key(surface, key_event(VK_BACK.0)));
            assert!(crate::input::key(surface, key_event(VK_RETURN.0)));
        }
        assert_eq!(
            crate::text_input::accessible_value(&input_b).map(|v| v.text),
            Some("o".to_string()),
            "Window A's stale char must not leak into Window B and Window B edits must apply"
        );
        assert!(
            surface
                .take_events()
                .iter()
                .any(|(id, kind, _)| *id == 72 && *kind == EventKind::SubmitEditing),
            "Return in Window B must submit Window B's input"
        );

        // Also verify `forget_window` clears pending chars belonging to a closed window.
        crate::text_input::arm_behind_for_test(surface);
        {
            let _root = enter(surface, 70);
            crate::text_input::char_input(surface, "z");
        }
        assert!(crate::text_input::has_pending(surface));
        crate::text_input::forget_window(surface, 70);
        assert!(!crate::text_input::has_pending(surface));

        crate::text_input::stopped(surface);
        // SAFETY: the test's own windows.
        unsafe {
            let _ = DestroyWindow(hwnd_a);
            let _ = DestroyWindow(hwnd_b);
        }
        surface.windows.borrow_mut().clear();
    }

    #[cfg(feature = "js")]
    #[test]
    fn same_window_stranded_char_after_shortcut_fails_pause_input() {
        use std::{
            sync::{Arc, Mutex},
            time::{Duration, Instant},
        };

        use nsh_engine::{Bundle, EngineConfig};
        use windows::Win32::UI::{
            Input::KeyboardAndMouse::VK_F7,
            WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW},
        };

        let code = nsh_bundler::compile_module(
            "StrandedPauseInput.tsx",
            r#"
            import { View, keymap, mount, signal } from "nsh";
            mount(() => {
                const count = signal(0);
                keymap.bind("f7", () => count.update(n => n + 1), { when: "always" });
                return <View accessibilityLabel={`count:${count()}`} style={{ flex: 1 }} />;
            });
            "#,
            &[],
        )
        .unwrap();
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        app.load_with_config(EngineConfig::new(Bundle::source(code)));
        let surface = app.surface();

        let pump = || {
            let mut msg = MSG::default();
            // SAFETY: drains queued messages on this test's UI thread.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = DispatchMessageW(&msg);
                }
            }
            surface.drain();
        };

        // Wait for the keymap to mount with no focused TextInput.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !crate::keymap::key(
            surface,
            &crate::input::KeyEvent {
                vk: VK_F7.0,
                down: true,
                repeat: false,
                modifiers: Default::default(),
                scan: 0,
                extended: false,
                sys: false,
                translated: false,
                time: None,
            },
        ) {
            pump();
            assert!(Instant::now() < deadline, "F7 keymap binding did not mount");
            std::thread::sleep(Duration::from_millis(5));
        }

        // Queue a printable character in the same blurred window before the engine catches up.
        assert!(crate::text_input::is_armed(surface));
        crate::text_input::char_input(surface, "x");
        assert!(crate::text_input::has_pending(surface));

        let result: Arc<Mutex<Option<Result<(), String>>>> = Arc::new(Mutex::new(None));
        let slot = result.clone();
        app.pause_input(move |res| {
            *slot.lock().unwrap() = Some(res);
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        while result.lock().unwrap().is_none() {
            pump();
            assert!(Instant::now() < deadline, "pause_input did not resolve");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            result.lock().unwrap().clone(),
            Some(Err("pending input has no editable focus target".into()))
        );

        // Multi-window case: background Window A retains a focused editable TextInput while
        // foreground Window B (active_window == Some(Some(B))) has no focused input. Triggering
        // F7 + `x` in Window B must still preserve `x` so `pause_input` rejects it rather than
        // dropping it because of Window A's retained `FOCUS.view`.
        app.resume_input();
        let (hwnd_a, root_a) = make_test_window(surface, 70);
        let (hwnd_b, _root_b) = make_test_window(surface, 71);
        let input_a = NshView::new(72, ViewKind::Input);
        input_a.insert_before(&root_a, None);
        crate::text_input::create(surface, &input_a);
        crate::text_input::config(surface, &input_a, &nsh_core::InputConfig::default());
        crate::text_input::window_focus_for(surface, 70, true);
        crate::text_input::focus(&input_a);
        assert!(crate::text_input::wants_text(surface));

        // Switch Win32 active window to Window B (which has no focused TextInput).
        crate::text_input::window_focus_for(surface, 70, false);
        crate::text_input::window_focus_for(surface, 71, true);
        assert!(
            crate::text_input::wants_text(surface),
            "background Window A retains its focused TextInput"
        );

        {
            let _root = enter(surface, 71);
            assert!(crate::keymap::key(
                surface,
                &crate::input::KeyEvent {
                    vk: VK_F7.0,
                    down: true,
                    repeat: false,
                    modifiers: Default::default(),
                    scan: 0,
                    extended: false,
                    sys: false,
                    translated: false,
                    time: None,
                },
            ));
            assert!(crate::text_input::is_armed(surface));
            crate::text_input::char_input(surface, "x");
        }
        assert!(crate::text_input::has_pending(surface));

        let multi_result: Arc<Mutex<Option<Result<(), String>>>> = Arc::new(Mutex::new(None));
        let multi_slot = multi_result.clone();
        app.pause_input(move |res| {
            *multi_slot.lock().unwrap() = Some(res);
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        while multi_result.lock().unwrap().is_none() {
            pump();
            assert!(
                Instant::now() < deadline,
                "multi-window pause_input did not resolve"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            multi_result.lock().unwrap().clone(),
            Some(Err("pending input has no editable focus target".into()))
        );
        assert_eq!(
            crate::text_input::accessible_value(&input_a).map(|v| v.text),
            Some(String::new()),
            "Window B's stranded char must not leak into background Window A's input"
        );

        app.stop();
        // SAFETY: the test's own windows.
        unsafe {
            let _ = DestroyWindow(hwnd_a);
            let _ = DestroyWindow(hwnd_b);
        }
        surface.windows.borrow_mut().clear();
    }

    #[test]
    fn programmatic_input_focus_reclaims_a_child_but_leaves_a_sibling_alone() {
        use nsh_core::InputConfig;
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};

        let host = crate::AppView::new(None, Default::default()).unwrap();
        let app = crate::AppView::new(Some(host.hwnd()), Default::default()).unwrap();
        let surface = app.surface();
        let sibling = crate::window::test_child(host.hwnd());
        let child = crate::window::test_child(app.hwnd());
        let input = NshView::new(60, ViewKind::Input);
        input.insert_before(&surface.root, None);
        crate::text_input::create(surface, &input);
        crate::text_input::config(surface, &input, &InputConfig::default());

        for (from, expected) in [(child, app.hwnd()), (child, app.hwnd()), (sibling, sibling)] {
            // SAFETY: these windows are owned by this test thread.
            unsafe {
                let _ = SetFocus(Some(from));
                assert_eq!(GetFocus(), from);
                crate::text_input::focus(&input);
                assert_eq!(GetFocus(), expected);
            }
            assert_eq!(crate::text_input::focused(surface).as_ref(), Some(&input));
        }

        crate::text_input::stopped(surface);
        // SAFETY: destroying the host also destroys its child windows.
        unsafe { DestroyWindow(host.hwnd()).unwrap() };
    }

    #[test]
    fn other_windows_ignore_a_focused_field_for_input_keymap_scroll_and_context_menu() {
        use std::sync::Arc;

        use nsh_core::{
            EventKind, InputConfig, MountItem,
            geometry::size,
            keymap::{Key, KeyBinding, Keymap, Keystroke, Modifiers, When},
        };
        use windows::Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::{
                Input::KeyboardAndMouse::{VK_APPS, VK_BACK, VK_END},
                WindowsAndMessaging::WM_IME_SETCONTEXT,
            },
        };

        let key_event = |vk: u16| crate::input::KeyEvent {
            vk,
            down: true,
            repeat: false,
            modifiers: Default::default(),
            scan: 0,
            extended: false,
            sys: false,
            translated: false,
            time: None,
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.record_events();
        open_test_window(surface, 7, None);
        open_test_window(surface, 8, None);
        let hwnd_b = hwnd_of(surface, 8).unwrap();
        {
            let mut m = surface.mounter.borrow_mut();
            for item in [
                MountItem::Frame {
                    id: 7,
                    frame: crate::geom::rect(0.0, 0.0, 400.0, 300.0),
                },
                MountItem::Frame {
                    id: 8,
                    frame: crate::geom::rect(0.0, 0.0, 400.0, 300.0),
                },
                MountItem::Create {
                    id: 10,
                    kind: ViewKind::Input,
                },
                MountItem::Insert {
                    parent: 7,
                    child: 10,
                    before: None,
                },
                MountItem::Frame {
                    id: 10,
                    frame: crate::geom::rect(10.0, 10.0, 200.0, 30.0),
                },
                MountItem::Create {
                    id: 20,
                    kind: ViewKind::Scroll,
                },
                MountItem::Insert {
                    parent: 8,
                    child: 20,
                    before: None,
                },
                MountItem::Frame {
                    id: 20,
                    frame: crate::geom::rect(0.0, 0.0, 400.0, 300.0),
                },
                MountItem::ScrollContent {
                    id: 20,
                    size: size(Points(400.0), Points(2000.0)),
                },
            ] {
                m.apply(surface, &item);
            }
            m.end_batch(surface);
        }

        let input_a = surface.view(10).unwrap();
        crate::text_input::config(surface, &input_a, &InputConfig::default());
        crate::text_input::value(&input_a, "abc", 1);
        input_a.state_mut().events.set(EventKind::ContextMenu, true);
        crate::text_input::focus(&input_a);
        let input_text = || {
            crate::text_input::accessible_value(&input_a)
                .expect("input value")
                .text
        };
        assert_eq!(crate::text_input::focused(surface), Some(input_a.clone()));
        assert_eq!(input_text(), "abc");

        let k = Keystroke {
            modifiers: Modifiers::default(),
            key: Key::Char('k'),
        };
        crate::keymap::set(
            surface,
            Arc::new(Keymap::new(vec![KeyBinding::new(
                42,
                k,
                When::NotEditing,
                false,
            )])),
        );
        surface.take_events();

        // While window B receives input, window A's focused field must not capture it.
        {
            let _b = enter(surface, 8);

            crate::text_input::char_input(surface, "z");
            assert_eq!(
                input_text(),
                "abc",
                "typing in window B must not edit window A's focused field"
            );

            assert!(
                !crate::text_input::key(surface, &key_event(VK_BACK.0)),
                "Backspace in window B must not be handled by window A's focused field"
            );
            assert_eq!(
                input_text(),
                "abc",
                "Backspace in window B must not delete from window A's focused field"
            );

            assert!(
                crate::text_input::ime(surface, hwnd_b, WM_IME_SETCONTEXT, WPARAM(1), LPARAM(0))
                    .is_none(),
                "IME messages on window B must not route to window A's focused field"
            );

            assert!(
                crate::keymap::key(surface, &key_event(0x4B)),
                "non-editing keymap binding in window B must fire despite window A's focused field"
            );
            let events = surface.take_events();
            assert!(
                events
                    .iter()
                    .any(|(_, kind, _)| *kind == EventKind::KeyCommand),
                "window B keymap binding must emit KeyCommand"
            );

            assert!(
                crate::scroll::key(surface, &key_event(VK_END.0), 200.0, 150.0),
                "keyboard scrolling in window B must work despite window A's focused field"
            );

            assert!(
                !crate::keyboard::context_menu(surface, &key_event(VK_APPS.0)),
                "Menu key in window B must not open window A's focused field context menu"
            );
            assert!(
                surface.take_events().is_empty(),
                "Menu key in window B must not emit ContextMenu on window A's field"
            );

            // Even while window A's field has an active IME composition, window B's keymap runs.
            crate::text_input::start_ime_composition_for_test(surface, &input_a);
            assert!(crate::text_input::composing_focused_in(surface, 7));
            assert!(!crate::text_input::composing_focused_in(surface, 8));
            assert!(
                crate::keymap::key(surface, &key_event(0x4B)),
                "window B keymap must fire even while window A's field is composing"
            );
            surface.take_events();
            let _ = crate::text_input::record_composition_notifications_for_test(true, || {
                crate::text_input::commit_composition(&input_a);
            });
            assert!(!crate::text_input::composing_focused(surface));
        }

        // Window focus tracks which window is active: WM_SETFOCUS on window B must not
        // reactivate window A's caret, and switching back to window A restores it.
        {
            let _a = enter(surface, 7);
            crate::text_input::window_focus(surface, true);
        }
        assert!(crate::text_input::is_active_for_test(&input_a));
        {
            let _a = enter(surface, 7);
            crate::text_input::window_focus(surface, false);
        }
        assert!(!crate::text_input::is_active_for_test(&input_a));
        {
            let _b = enter(surface, 8);
            crate::text_input::window_focus(surface, true);
        }
        assert!(
            !crate::text_input::is_active_for_test(&input_a),
            "WM_SETFOCUS on window B must not reactivate window A's focused field"
        );
        // Programmatically focusing a field in window A while window B is active leaves it inactive.
        crate::text_input::blur(&input_a);
        crate::text_input::focus(&input_a);
        assert!(
            !crate::text_input::is_active_for_test(&input_a),
            "focusing a field in background window A while window B is active must keep caret inactive"
        );
        // Switching back to window A reactivates its field; jumping straight to window B
        // (as background `window::set_foreground` does) deactivates it again.
        {
            let _a = enter(surface, 7);
            crate::text_input::window_focus(surface, true);
        }
        assert!(crate::text_input::is_active_for_test(&input_a));
        {
            let _b = enter(surface, 8);
            crate::text_input::window_focus(surface, true);
        }
        assert!(
            !crate::text_input::is_active_for_test(&input_a),
            "direct focus switch to window B must deactivate window A's focused field"
        );
        {
            let _a = enter(surface, 7);
            crate::text_input::window_focus(surface, true);
        }
        assert!(crate::text_input::is_active_for_test(&input_a));

        // Window A itself still handles typing, editing keys, editing-gated keymap and context menu.
        {
            let _a = enter(surface, 7);

            assert!(
                !crate::keymap::key(surface, &key_event(0x4B)),
                "non-editing keymap binding in window A must stay suppressed while editing"
            );

            crate::text_input::char_input(surface, "d");
            assert_eq!(input_text(), "abcd");

            assert!(crate::text_input::key(surface, &key_event(VK_BACK.0)));
            assert_eq!(input_text(), "abc");

            assert!(crate::keyboard::context_menu(
                surface,
                &key_event(VK_APPS.0)
            ));
            let events = surface.take_events();
            assert!(
                events
                    .iter()
                    .any(|(id, kind, _)| *id == 10 && *kind == EventKind::ContextMenu),
                "Menu key in window A must emit ContextMenu on window A's focused field"
            );
        }

        crate::text_input::stopped(surface);
        close_all(surface);
        // SAFETY: destroying the test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn background_window_switch_and_close_restore_text_input_and_caret() {
        use nsh_core::{InputConfig, MountItem};

        // Run on a dedicated thread so `run_in_background()` isolates thread-local
        // background focus state from other unit tests.
        std::thread::spawn(|| {
            crate::window::run_in_background();
            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();

            open_test_window(surface, 7, None);
            let hwnd_m = hwnd_of(surface, 7).unwrap();
            let win_m = get(surface, 7).unwrap();
            {
                let mut m = surface.mounter.borrow_mut();
                for item in [
                    MountItem::Frame {
                        id: 7,
                        frame: crate::geom::rect(0.0, 0.0, 400.0, 300.0),
                    },
                    MountItem::Create {
                        id: 10,
                        kind: ViewKind::Input,
                    },
                    MountItem::Insert {
                        parent: 7,
                        child: 10,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 10,
                        frame: crate::geom::rect(10.0, 10.0, 200.0, 30.0),
                    },
                ] {
                    m.apply(surface, &item);
                }
                m.end_batch(surface);
            }

            let input_m = surface.view(10).unwrap();
            crate::text_input::config(surface, &input_m, &InputConfig::default());
            crate::text_input::value(&input_m, "abc", 1);
            crate::text_input::focus(&input_m);

            // Show main <Window> M: it takes background keyboard focus and blinks its field's caret.
            first_show(surface, &win_m);
            assert_eq!(crate::window::foreground(), hwnd_m);
            assert!(crate::text_input::is_active_for_test(&input_m));
            assert!(
                crate::text_input::blinks_caret_for_test(&input_m),
                "visible focused window M must blink its field's caret"
            );

            // Open and show secondary <Window> S: `set_foreground(hwnd_s)` switches background focus
            // to S, deactivating M's caret and stopping its blink without hijacking M's field.
            open_test_window(surface, 8, None);
            let hwnd_s = hwnd_of(surface, 8).unwrap();
            let win_s = get(surface, 8).unwrap();
            first_show(surface, &win_s);
            assert_eq!(crate::window::foreground(), hwnd_s);
            assert!(
                !crate::text_input::is_active_for_test(&input_m),
                "switching background focus to window S must deactivate M's field"
            );
            assert!(
                !crate::text_input::blinks_caret_for_test(&input_m),
                "switching background focus to window S must stop M's caret blink"
            );
            {
                let active_id = crate::window::app_window_root(crate::window::foreground());
                assert_eq!(active_id, Some(8));
                let _s = active_id.and_then(|id| enter(surface, id));
                crate::text_input::char_input(surface, "x");
            }
            assert_eq!(
                crate::text_input::accessible_value(&input_m)
                    .expect("input value")
                    .text,
                "abc"
            );

            // Closing S must hand background keyboard focus back to visible window M (even though
            // the host window is hidden), reactivating M's caret and accepting typing in M again.
            assert!(removed(surface, &win_s.view));
            assert_eq!(
                crate::window::foreground(),
                hwnd_m,
                "closing secondary window S must return background focus to visible window M"
            );
            assert!(
                crate::text_input::is_active_for_test(&input_m),
                "returning background focus to M must reactivate its field"
            );
            assert!(
                crate::text_input::blinks_caret_for_test(&input_m),
                "returning background focus to M must resume its caret blink"
            );
            {
                let active_id = crate::window::app_window_root(crate::window::foreground());
                assert_eq!(active_id, Some(7));
                let _m = active_id.and_then(|id| enter(surface, id));
                crate::text_input::char_input(surface, "d");
            }
            assert_eq!(
                crate::text_input::accessible_value(&input_m)
                    .expect("input value")
                    .text,
                "abcd"
            );

            crate::text_input::stopped(surface);
            close_all(surface);
            // SAFETY: destroying the test app host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn release_surface_unplaces_composed_items_on_app_window() {
        struct ComposedProbe {
            calls: Rc<RefCell<Vec<(HWND, bool)>>>,
        }
        impl crate::view::Hosted for ComposedProbe {
            fn draw(&self, _cx: &mut crate::render::DrawCx<'_>, _size: (f32, f32)) {}
            fn composed(&self) -> bool {
                true
            }
            fn compose_at_in(
                &self,
                owner: HWND,
                at: Option<&crate::compose::Placement>,
                _clips: &[crate::compose::RoundedClip],
            ) -> bool {
                self.calls.borrow_mut().push((owner, at.is_some()));
                false
            }
        }
        struct Cleanup<'a>(&'a Surface, HWND);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                close_all(self.0);
                // SAFETY: destroying the test app host window.
                let _ = unsafe { DestroyWindow(self.1) };
            }
        }

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let _cleanup = Cleanup(surface, app.hwnd());
        let sec_hwnd = open_test_window(surface, 98, None);
        let sec = get(surface, 98).expect("test app window");
        sec.show_state.set(ShowState::Opened);
        let calls = Rc::new(RefCell::new(Vec::new()));
        sec.composed.borrow_mut().push(Rc::new(ComposedProbe {
            calls: calls.clone(),
        }));

        // Even without a resident swap chain, hiding an opened app window
        // unplaces its composed items once.
        sync_visibility(surface);
        assert_eq!(&*calls.borrow(), &[(sec_hwnd, false)]);
        assert!(sec.composed.borrow().is_empty());

        // Releasing again while hidden does not replay `placed(None)`.
        release_surface(&sec);
        assert_eq!(calls.borrow().len(), 1);
    }

    #[test]
    fn closing_app_window_does_not_unplace_composed_items() {
        struct ComposedProbe {
            calls: Rc<RefCell<Vec<(HWND, bool)>>>,
        }
        impl crate::view::Hosted for ComposedProbe {
            fn draw(&self, _cx: &mut crate::render::DrawCx<'_>, _size: (f32, f32)) {}
            fn composed(&self) -> bool {
                true
            }
            fn compose_at_in(
                &self,
                owner: HWND,
                at: Option<&crate::compose::Placement>,
                _clips: &[crate::compose::RoundedClip],
            ) -> bool {
                self.calls.borrow_mut().push((owner, at.is_some()));
                false
            }
        }
        struct Cleanup<'a>(&'a Surface, HWND);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                close_all(self.0);
                // SAFETY: destroying the test app host window.
                let _ = unsafe { DestroyWindow(self.1) };
            }
        }

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let _cleanup = Cleanup(surface, app.hwnd());
        let _sec_hwnd = open_test_window(surface, 99, None);
        let sec = get(surface, 99).expect("test app window");
        sec.show_state.set(ShowState::Opened);
        let calls = Rc::new(RefCell::new(Vec::new()));
        sec.composed.borrow_mut().push(Rc::new(ComposedProbe {
            calls: calls.clone(),
        }));

        // `closed` hides the window before the app removes its root; neither
        // the synchronous hide nor subsequent surface release or destruction
        // may call `placed(None)`.
        closed(surface, 99, WindowCloseCause::ClosePress);
        sync_visibility(surface);
        release_surface(&sec);
        close_all(surface);
        assert!(calls.borrow().is_empty());
    }

    #[test]
    fn prepare_growth_resolves_visible_to_outer_to_client_and_skips_cross_scale() {
        use nsh_core::desktop::{Display, DisplayId, WindowFrame};
        use windows::Win32::Graphics::Gdi::HMONITOR;

        use crate::window_state::{Screen, Screens, target_outer_rect_same_scale_in};

        let make_screen = |id: u64,
                           left: i32,
                           top: i32,
                           right: i32,
                           bottom: i32,
                           scale: f32,
                           primary: bool| {
            let native = RECT {
                left,
                top,
                right,
                bottom,
            };
            Screen {
                monitor: HMONITOR(id as usize as *mut _),
                native,
                work: native,
                scale,
                display: Display::new(DisplayId(id), Bounds::default(), Bounds::default(), primary),
            }
        };
        let screens = Screens::layout(vec![
            make_screen(1, 0, 0, 1920, 1080, 1.0, true),
            make_screen(2, 1920, 0, 4800, 1620, 1.5, false),
        ]);
        let primary = &screens.0[0];
        let current_visible = RECT {
            left: 100,
            top: 50,
            right: 700,
            bottom: 450,
        };
        let same_scale_grow = WindowFrame {
            width: Some(nsh_core::Points(1000.0)),
            height: Some(nsh_core::Points(700.0)),
            ..Default::default()
        };

        // Hidden-titlebar window at 100% DPI: visible 1000x700 -> outer 1014x707
        // -> client 1000x699 (not double-subtracted to 986x692).
        let outer_hidden = target_outer_rect_same_scale_in(
            &screens,
            primary,
            current_visible,
            (7, 0, 7, 7),
            &same_scale_grow,
        )
        .expect("same-scale grow resolves outer rect");
        assert_eq!(
            (
                outer_hidden.right - outer_hidden.left,
                outer_hidden.bottom - outer_hidden.top
            ),
            (1014, 707)
        );
        assert_eq!(
            client_pixels_from_outer(outer_hidden, false, (7, 1, 7, 7)),
            (1000, 699)
        );

        // Standard framed window: same outer 1014x707 minus (7, 31, 7, 7) -> client 1000x669.
        assert_eq!(
            client_pixels_from_outer(outer_hidden, false, (7, 31, 7, 7)),
            (1000, 669)
        );

        // Frameless window: zero DWM margins and frame_extents ignored -> client 1000x700.
        let outer_frameless = target_outer_rect_same_scale_in(
            &screens,
            primary,
            current_visible,
            (0, 0, 0, 0),
            &same_scale_grow,
        )
        .expect("same-scale frameless grow resolves outer rect");
        assert_eq!(
            client_pixels_from_outer(outer_frameless, true, (7, 31, 7, 7)),
            (1000, 700)
        );

        // Moving onto the 150% secondary monitor returns None so prepare_growth
        // skips pre-rendering for cross-DPI moves.
        let cross_scale_move = WindowFrame {
            x: Some(nsh_core::Points(2100.0)),
            y: Some(nsh_core::Points(100.0)),
            width: Some(nsh_core::Points(1000.0)),
            height: Some(nsh_core::Points(700.0)),
            ..Default::default()
        };
        assert_eq!(
            target_outer_rect_same_scale_in(
                &screens,
                primary,
                current_visible,
                (7, 0, 7, 7),
                &cross_scale_move
            ),
            None
        );
    }
}
