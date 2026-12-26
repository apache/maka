//! The window's chrome (`nsh/desktop`): its title, the hidden title bar,
//! full screen, the menu bar and context menus.
//!
//! - **Hidden title bar** ([`TitleBarStyle::Hidden`]): `WM_NCCALCSIZE`
//!   gives the client area the window's whole height (the side and bottom
//!   resize borders stay non-client, invisible as on any Windows 10 / 11
//!   window), and `WM_NCHITTEST` answers for the top: its resize border,
//!   the caption buttons (`HTMINBUTTON`, `HTMAXBUTTON`, `HTCLOSE`, so that
//!   Windows 11 shows its snap layouts over the maximize button) and the
//!   views marked `windowDrag` (`HTCAPTION`: the system moves the window,
//!   maximizes it on a double click and opens its menu on a right click).
//!   The caption buttons are drawn over the app ([`draw`]), in Windows 11's
//!   style, following the app's appearance; non-client clicks on them are
//!   handled here, never by `DefWindowProc`, which would draw Windows 95's.
//! - **Drag regions** work with the system title bar too: a view marked
//!   `windowDrag` answers `HTCAPTION` anywhere. A primary press there is
//!   held with the mouse captured ([`WindowPress`]): moved past the
//!   system's drag rectangle, it becomes the system's move of the window;
//!   released before that, it reaches the app as a click, so overlays see
//!   a press outside them and close.
//! - **Menus**: the application menu is the Win32 menu bar (`SetMenu`) of the
//!   surface's own window and of every normal window of the app's own, each
//!   with a menu of its own, not shown while the window's title bar is hidden
//!   or it is in full screen; the roles of an item act on the window it was
//!   chosen in (its bar, its context menu, a shortcut pressed in it). In-app
//!   context and edit menus are rendered by [`crate::popup_menu`] using
//!   Direct2D/DirectWrite with rounded corners, compact rows, optional icons,
//!   and scrollable overflow, falling back automatically to Win32
//!   `TrackPopupMenuEx` (`HMENU`) for tray menus, when High Contrast or a
//!   screen reader is active, or if Direct2D creation/painting fails. Native
//!   bars and fallback menus are themed dark with the app (uxtheme's
//!   `SetPreferredAppMode` for menus, `WM_UAHDRAWMENU*` for the bar). Their
//!   shortcuts are matched here before the keys reach the app; the editing
//!   roles act on the focused text field by sending it their keys. A popup for
//!   a selectable view's context-menu request sends Copy and Select All to that
//!   view's selection instead.
//! - **Menu icons** are `hbmpItem` bitmaps: 32-bit premultiplied DIB sections
//!   of `SM_CXSMICON` at the window's DPI, which Windows alpha blends, set
//!   as each icon arrives from the image loader and kept with their menu
//!   ([`MenuIcons`]). A popup is sized when it opens, so a context menu waits
//!   for its icons, at most [`ICON_WAIT`], before it opens (the message loop
//!   keeps running meanwhile). Windows has no
//!   template bitmaps: an SVG is painted in the text color of the menu's
//!   theme when it is made, and the menu bar's are made again when the
//!   appearance or the DPI changes.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use nsh_core::{
    Color, EventKind, EventPayload, ImageSource, PayloadValue, ROOT_ID,
    desktop::{
        DesktopCommand, Key, MenuAction, MenuItem, MenuLabels, MenuRole, Shortcut, WindowControl,
        WindowKind, WindowRequest, menu_icon,
    },
    geometry::{Edges, Points},
};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Direct2D::ID2D1DeviceContext,
            Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, COLOR_GRAYTEXT, COLOR_MENUTEXT,
                CreateDIBSection, CreateSolidBrush, DIB_RGB_COLORS, DT_CENTER, DT_HIDEPREFIX,
                DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, FillRect, GetMonitorInfoW,
                GetSysColor, GetWindowDC, HBITMAP, HDC, MONITOR_DEFAULTTONEAREST, MONITORINFO,
                MonitorFromRect, MonitorFromWindow, ReleaseDC, SetBkMode, SetTextColor,
                TRANSPARENT,
            },
        },
        System::LibraryLoader::{GetProcAddress, LoadLibraryW},
        UI::{
            Controls::{
                DRAWITEMSTRUCT, ODS_DISABLED, ODS_GRAYED, ODS_HOTLIGHT, ODS_INACTIVE, ODS_NOACCEL,
                ODS_SELECTED,
            },
            HiDpi::GetSystemMetricsForDpi,
            Input::KeyboardAndMouse::{
                GetCapture, ReleaseCapture, SetCapture, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
                TrackMouseEvent, VIRTUAL_KEY, VK_ADD, VK_BACK, VK_DECIMAL, VK_DELETE, VK_DIVIDE,
                VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_F24, VK_HOME, VK_INSERT, VK_LEFT, VK_NEXT,
                VK_NUMPAD0, VK_NUMPAD9, VK_OEM_1, VK_OEM_2, VK_OEM_3, VK_OEM_4, VK_OEM_5, VK_OEM_6,
                VK_OEM_7, VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_PRIOR,
                VK_RETURN, VK_RIGHT, VK_SPACE, VK_SUBTRACT, VK_TAB, VK_UP,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{PCSTR, PCWSTR, w},
};
use windows_numerics::Vector2;

use crate::{
    input::{KeyEvent, Modifiers},
    render::{color_f, rect_f},
    surface::Surface,
    view::NshView,
};

/// The hidden title bar's height when the app gives none, in points
/// (Windows 11's caption).
const DEFAULT_CAPTION_HEIGHT: f32 = 32.0;

/// A caption button's width, in points.
const BUTTON_WIDTH: f32 = 46.0;

/// The undocumented messages that draw the menu bar (uxtheme's
/// "UAH" menus): the whole bar, then each item.
const WM_UAHDRAWMENU: u32 = 0x0091;
const WM_UAHDRAWMENUITEM: u32 = 0x0092;

/// What `WM_UAHDRAWMENU` points to.
#[repr(C)]
struct UahMenu {
    hmenu: HMENU,
    hdc: HDC,
    flags: u32,
}

/// What `WM_UAHDRAWMENUITEM` points to.
#[repr(C)]
struct UahDrawMenuItem {
    dis: DRAWITEMSTRUCT,
    um: UahMenu,
    /// The item's position in the bar (then metrics nobody reads here).
    position: i32,
}

/// An item of a Win32 menu: what choosing it does.
#[derive(Clone, Copy)]
struct Entry {
    /// The app's id (0: none).
    id: u32,
    role: Option<MenuRole>,
}

/// The application menu as the menu bar of one window. Each window has a
/// menu of its own: a window destroys the menu it shows as it goes, and its
/// icons are drawn for its DPI.
struct Bar {
    hwnd: HWND,
    menu: HMENU,
    /// What its items do, by command id - 1.
    entries: Vec<Entry>,
    icons: MenuIcons,
}

/// Where a context menu opens.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PopupAnchor {
    /// At the current cursor position.
    Cursor,
    /// Client-area points of the popup's target window.
    Client(f32, f32),
    /// Physical screen pixels (e.g. a system tray icon or keyboard-anchored edit menu).
    Screen(POINT),
}

/// A context menu: its items and where it shows.
pub(crate) struct Popup {
    items: Arc<[MenuItem]>,
    at: PopupAnchor,
    /// `at` is the menu's top-end corner rather than its top-start one: it
    /// opens towards the left (a right-to-left layout's, anchored to a
    /// view's bottom-end corner).
    end: bool,
    /// What the items of a menu of the platform's own do, by id - 1 (the
    /// app's menus report their ids instead).
    actions: Vec<Action>,
    /// The selectable area this popup was requested on, if any.
    area: Option<NshView>,
    /// The app's `Menu.popup` waits for it to close (the tray's menu is
    /// not one the app awaits).
    awaited: bool,
    /// An input's edit menu (`Command::OpenEditMenu`):
    /// [`close_edit_menu`] closes it.
    edit_menu: bool,
    /// The tray icon's menu: [`tray_changed`] keeps it current while it
    /// waits to show or is open.
    tray: bool,
}

/// The tray icon's menu while it is open: the app replaces the tray's
/// menu as it likes (`Tray.set` from an effect), and an item chosen from
/// it must carry the app's current id, not one the app has let go (#5106).
struct TrayMenu {
    menu: HMENU,
    /// Its items' shape ([`menu_shape`]).
    shape: Vec<u8>,
    /// Its commands, as [`append`] numbered them.
    entries: Vec<Entry>,
}

/// What an item of a menu of the platform's own does.
pub(crate) type Action = Rc<dyn Fn(&Rc<Surface>)>;

/// A surface's chrome.
#[derive(Default)]
pub(crate) struct Chrome {
    /// The labels the core translates for this surface's language: the
    /// platform's own menus and the role items with no label of their own
    /// show them.
    pub(crate) labels: RefCell<MenuLabels>,
    /// The application menu as the app set it.
    app_menu: RefCell<Option<Arc<[MenuItem]>>>,
    /// The application menu shown: the app's, completed with the standard
    /// menus ([`nsh_core::desktop::menu_bar`]), titled in the current labels.
    menu: RefCell<Option<Arc<[MenuItem]>>>,
    /// The menu bars shown: one per window that shows the application menu
    /// ([`shows_bar`]).
    bars: RefCell<Vec<Bar>>,
    /// The context menu to show once the batch is applied.
    popup: RefCell<Option<Popup>>,
    /// Generation counter for queued popup requests so stale icon callbacks
    /// and `ICON_WAIT` timers never post redundant `WM_NSH_MENU` wakeups.
    popup_gen: Rc<Cell<u64>>,
    /// The last context-menu request, consumed by the app's next popup.
    pub(crate) context_area: RefCell<Option<NshView>>,
    /// The loads of its icons, which it opens once it has or after
    /// [`ICON_WAIT`].
    popup_icons: RefCell<Vec<crate::image::Load>>,
    /// The app's context menu (`DesktopCommand::PopupMenu`) is tracking
    /// now: [`close_app_popup`] ends it.
    tracking_app_popup: Cell<bool>,
    /// [`close_app_popup`] ended it: its answer is settled, so its close is
    /// not reported (it would settle a menu shown after it).
    app_popup_ended: Cell<bool>,
    /// An input's edit menu is tracking now: [`close_edit_menu`] ends it.
    tracking_edit_menu: Cell<bool>,
    /// The tray icon's menu, while it is tracking.
    tray_menu: RefCell<Option<TrayMenu>>,
    /// The app's context menu tracking now, and the item a test chose
    /// from it (`nsh test --target windows`), carried out once it closes.
    #[cfg(feature = "dev")]
    tracked_popup: RefCell<Option<Arc<[MenuItem]>>>,
    #[cfg(feature = "dev")]
    test_choice: Cell<Option<(u32, Option<MenuRole>)>>,
    /// Whether the app listens to quit requests, the request it has not
    /// answered yet, and its options ([`crate::quit_request`]).
    pub(crate) quit_requests: crate::quit_request::QuitRequests,
    /// Window whose `WM_NCRBUTTONDOWN` on a `windowDrag` view was delivered
    /// to an app context menu, so the paired `WM_NCRBUTTONUP` is consumed
    /// instead of opening the system title-bar menu.
    nc_rbutton: Cell<Option<HWND>>,
}

impl Chrome {
    /// Captures and consumes this surface's context-menu request. Native
    /// tracking starts later; cancellation still consumes the request.
    pub(crate) fn app_popup(&self, items: Arc<[MenuItem]>, at: Option<(f32, f32)>) -> Popup {
        Popup {
            items,
            at: at.map_or(PopupAnchor::Cursor, |(x, y)| PopupAnchor::Client(x, y)),
            end: false,
            actions: Vec::new(),
            area: self.context_area.take(),
            awaited: true,
            edit_menu: false,
            tray: false,
        }
    }
}

/// Chooses the item of the app's open context menu at the end of `path`
/// (the labels of the submenus on the way, then its own), as a click on it
/// does: the menu ends, then the item is carried out (`nsh test --target
/// windows`).
#[cfg(feature = "dev")]
pub(crate) fn choose_open_menu(surface: &Surface, path: &[String]) -> Result<(), String> {
    let items = surface
        .chrome
        .tracked_popup
        .borrow()
        .clone()
        .ok_or("no context menu is open")?;
    let mut level: &[MenuItem] = &items;
    for (n, label) in path.iter().enumerate() {
        let last = n + 1 == path.len();
        let item = level
            .iter()
            .find(|item| match item {
                MenuItem::Action(action) => last && action.label == *label,
                MenuItem::Submenu { label: l, .. } => !last && l == label,
                MenuItem::Separator => false,
            })
            .ok_or_else(|| format!("the menu has no item {label:?}"))?;
        match item {
            MenuItem::Action(action) => {
                surface
                    .chrome
                    .test_choice
                    .set(Some((action.id, action.role)));
            }
            MenuItem::Submenu { items, .. } => level = items,
            MenuItem::Separator => {}
        }
    }
    crate::popup_menu::cancel();
    // SAFETY: ends any native Win32 menu this thread tracks.
    let _ = unsafe { EndMenu() };
    Ok(())
}

/// Closes the app's open context menu with nothing chosen.
#[cfg(feature = "dev")]
pub(crate) fn close_open_menu(surface: &Surface) -> Result<(), String> {
    if surface.chrome.tracked_popup.borrow().is_some() {
        // SAFETY: ends the menu this thread tracks.
        let _ = unsafe { EndMenu() };
        return Ok(());
    }
    let queued_edit_menu = surface
        .chrome
        .popup
        .borrow()
        .as_ref()
        .is_some_and(|p| p.edit_menu);
    if queued_edit_menu {
        close_edit_menu(surface);
        return Ok(());
    }
    crate::popup_menu::cancel();
    // SAFETY: ends any native Win32 menu this thread tracks.
    let _ = unsafe { EndMenu() };
    Ok(())
}

fn top_level(hwnd: HWND) -> bool {
    crate::window_state::top_level(hwnd)
}

fn zoomed(hwnd: HWND) -> bool {
    // SAFETY: a plain query.
    unsafe { IsZoomed(hwnd) }.as_bool()
}

/// The attributes of top-level window `hwnd` (the main one or one of the
/// app's own), outside full screen, which has no frame of any kind.
fn framed_attrs(hwnd: HWND) -> Option<crate::shell::Attrs> {
    if hwnd.is_invalid() || !top_level(hwnd) || crate::window::is_full_screen(hwnd) {
        return None;
    }
    crate::window::shell(hwnd).map(|s| s.attrs())
}

/// The window's title bar is hidden now: the system frame stays, the
/// caption buttons are drawn over the app.
fn hidden(hwnd: HWND) -> bool {
    framed_attrs(hwnd).is_some_and(|a| a.hidden_title_bar())
}

/// The window has no system frame now: its client area is all of it.
fn frameless(hwnd: HWND) -> bool {
    framed_attrs(hwnd).is_some_and(|a| a.frameless())
}

/// The window's title bar is the app's now (hidden, or no frame): the menu
/// bar does not show.
fn custom_caption(hwnd: HWND) -> bool {
    framed_attrs(hwnd).is_some_and(|a| a.custom_caption())
}

/// The hidden title bar's height, in points: the app's, else Windows'.
fn caption_height(hwnd: HWND) -> f32 {
    crate::window::shell(hwnd)
        .and_then(|s| s.attrs().title_bar.height)
        .map_or(DEFAULT_CAPTION_HEIGHT, |h| h.0)
}

/// Where the drawn caption buttons sit, in points: `(top, bottom, right)`,
/// their band's top and bottom edges and its gap from the window's right
/// edge. With `titleBar.controlsOffset` the band moves `x` in from the
/// right edge and `y` down from the top, staying centered in the bar (the
/// same inset below it), so the hover fill stays inside an app's inset
/// header; else it fills the bar in the window's corner, as Windows' own.
fn caption_band(hwnd: HWND) -> (f32, f32, f32) {
    let height = caption_height(hwnd);
    let offset = crate::window::shell(hwnd).and_then(|s| s.attrs().title_bar.controls_offset);
    match offset {
        Some(p) => {
            let top = p.y.map_or(0.0, |y| y.0.clamp(0.0, height / 2.0));
            (top, height - top, p.x.0.max(0.0))
        }
        None => (0.0, height, 0.0),
    }
}

/// The resize border's thickness in pixels (also what a maximized window
/// hangs off its monitor by).
fn frame_thickness(hwnd: HWND) -> i32 {
    let dpi = crate::window::dpi(hwnd);
    // SAFETY: plain metric queries.
    unsafe {
        GetSystemMetricsForDpi(SM_CYFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

/// Pixels per point of window `hwnd`: live HWND DPI when valid, else the
/// surface's scale (unit tests without an HWND).
pub(crate) fn scale_of(surface: &Surface, hwnd: HWND) -> f32 {
    if !hwnd.is_invalid() {
        crate::window::dpi(hwnd) as f32 / 96.0
    } else {
        surface.scale()
    }
}

/// The window's client area, in its own pixels (empty when the window is
/// gone).
fn client_rect(hwnd: HWND) -> RECT {
    let mut rect = RECT::default();
    // SAFETY: a query with a local out value.
    let _ = unsafe { GetClientRect(hwnd, &mut rect) };
    rect
}

/// The width of the window's client area, in points.
fn client_width(surface: &Surface, hwnd: HWND) -> f32 {
    let rect = client_rect(hwnd);
    (rect.right - rect.left) as f32 / scale_of(surface, hwnd)
}

/// The area of window `hwnd`'s title bar while the app's: its height and
/// the width the drawn caption buttons take; nothing while the system's.
pub(crate) fn title_bar_area(hwnd: HWND) -> Edges<Points> {
    match framed_attrs(hwnd) {
        Some(attrs) if attrs.hidden_title_bar() => Edges {
            top: Points(caption_height(hwnd)),
            // No buttons drawn (the app draws its own): nothing at the end.
            right: Points(match crate::shell::caption_buttons(&attrs).len() {
                0 => 0.0,
                n => caption_band(hwnd).2 + n as f32 * BUTTON_WIDTH,
            }),
            bottom: Points(0.0),
            left: Points(0.0),
        },
        _ => Edges::default(),
    }
}

/// Tells the app the title bar's area of window `hwnd`: the environment's
/// for the main window, an event for one of the app's own.
fn update_area(surface: &Surface, hwnd: HWND) {
    let area = title_bar_area(hwnd);
    match crate::window::app_window_root(hwnd) {
        Some(id) => crate::app_window::title_bar_changed(surface, id, area),
        None => {
            let mut env = surface.environment.get();
            if env.title_bar != area {
                env.title_bar = area;
                surface.set_environment(env);
            }
        }
    }
}

/// The frame of window `hwnd` changed (its title bar, its frame, its
/// buttons): it recomputes its client area, and the menu bar and the
/// title bar's area follow.
pub(crate) fn frame_changed(surface: &Surface, hwnd: HWND) {
    // SAFETY: a plain call on a live window.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
    update_bar(surface, hwnd);
    update_area(surface, hwnd);
    crate::window::invalidate(hwnd);
    surface.invalidate();
}

// --- Commands ---------------------------------------------------------------------------

/// A desktop command on the main window (on the root).
pub(crate) fn command(surface: &Rc<Surface>, command: &DesktopCommand) {
    let hwnd = surface.hwnd();
    if hwnd.is_invalid() {
        return;
    }
    // The embedding app owns its window and the shell's integration: only
    // context menus, and the labels of the menus the view makes, work
    // there.
    if !top_level(hwnd) {
        match command {
            DesktopCommand::PopupMenu { .. }
            | DesktopCommand::ClosePopupMenu
            | DesktopCommand::SetMenuLabels(_) => {}
            DesktopCommand::RegisterGlobalShortcut { id, .. } => {
                crate::global_shortcut::answer(surface, *id, false);
                return;
            }
            _ => return,
        }
    }
    let c = &surface.chrome;
    match command {
        DesktopCommand::SetAttributes(diff) => crate::shell::apply(surface, hwnd, diff),
        DesktopCommand::Request(request) => {
            if crate::app_window::deferred(surface, ROOT_ID, hwnd, request) {
                return;
            }
            // SAFETY: a plain query on the surface's live window.
            let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
            match request {
                // A main window hidden at launch (nsh.json
                // `defaultVisible: false`) shows as it would have then:
                // drawn before DWM composites it, in the mode it opens in.
                WindowRequest::Show | WindowRequest::Focus
                    if surface.main_unshown.get() && !visible =>
                {
                    crate::app::show_main(surface, hwnd);
                }
                // Shown again: hiding it dropped its swap chain, so its frame
                // is drawn first, not once DWM composites it (#7442).
                WindowRequest::Show | WindowRequest::Focus
                    if !visible && !crate::window::is_minimized(hwnd) =>
                {
                    surface.paint();
                }
                _ => {}
            }
            if !crate::shell::request(hwnd, request) {
                // `Request(Close)`: past `closeOnPress`.
                crate::window_close::close(surface);
            }
        }
        // A window of the app's own's ([`crate::app_window`]).
        DesktopCommand::OpenWindow(_) => {}
        DesktopCommand::Quit => quit(surface),
        // The core applies it; the platform sees it for completeness.
        DesktopCommand::SetQuitMode(_) => {}
        DesktopCommand::SetQuitOnRequest(quit) => {
            crate::quit_request::set_listening(surface, !quit)
        }
        DesktopCommand::SetQuitRequestOptions(options) => {
            crate::quit_request::set_options(surface, *options);
        }
        DesktopCommand::CancelQuitRequest => {
            crate::quit_request::answer(surface);
        }
        // As the bar's item of the role, for the window that has the focus.
        DesktopCommand::PerformMenuRole(role) => {
            // SAFETY: reads this thread's active window.
            let active = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow() };
            let hwnd = if active.0.is_null() {
                surface.hwnd()
            } else {
                active
            };
            choose(surface, hwnd, 0, Some(*role), None);
        }
        // Quits as above, then the runner starts the app again; an
        // embedding app's window is its own.
        DesktopCommand::Restart => {
            if crate::app::request_restart() {
                quit(surface);
            }
        }
        DesktopCommand::SetMenu(menu) => {
            *c.app_menu.borrow_mut() = menu.clone();
            complete_menu(surface);
            show_menu_bar(surface);
        }
        // The Win32 menu bar always shows.
        DesktopCommand::SetMenuBar(_) => {}
        // The Dock menu is macOS's.
        DesktopCommand::SetDockMenu(_) => {}
        // The edit menus read them as they open, the menu bars now.
        DesktopCommand::SetMenuLabels(labels) => {
            c.labels.replace((**labels).clone());
            complete_menu(surface);
            show_menu_bar(surface);
        }
        DesktopCommand::PopupMenu { items, at } => {
            let hwnd = surface.hwnd();
            popup(
                surface,
                hwnd,
                c.app_popup(items.clone(), at.map(|p| (p.x.0, p.y.0))),
            )
        }
        DesktopCommand::ClosePopupMenu => close_app_popup(surface),
        DesktopCommand::SetTray(tray) => crate::tray::set(surface, tray.as_ref()),
        DesktopCommand::RegisterGlobalShortcut { id, shortcut } => {
            crate::global_shortcut::register(surface, *id, shortcut);
        }
        DesktopCommand::UnregisterGlobalShortcut(id) => {
            crate::global_shortcut::unregister(surface, *id)
        }
    }
}

/// Asks the message loop to show the context menu waiting; it takes the
/// menu, so a second ask does nothing.
fn post_popup(hwnd: HWND) {
    // SAFETY: posting to a window of this thread.
    let _ = unsafe { PostMessageW(Some(hwnd), crate::window::WM_NSH_MENU, WPARAM(0), LPARAM(0)) };
}

fn popup_icon_size(p: POINT, hwnd: HWND) -> (u32, f32) {
    let (target_dpi, _) = crate::popup_menu::monitor_dpi_and_work(p, hwnd);
    // SAFETY: plain DPI-aware system metric query.
    let side = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, target_dpi) }.max(1) as u32;
    (side, side as f32 / menu_icon::SIDE.0)
}

fn deliver_deferred_msg(deferred: crate::popup_menu::DeferredMsg) {
    // SAFETY: delivering either an already-dequeued message in FIFO order or
    // re-posting an outside right-button-down after this menu has settled.
    unsafe {
        match deferred {
            crate::popup_menu::DeferredMsg::Dispatch(msg) => {
                if msg.hwnd.is_invalid() || IsWindow(Some(msg.hwnd)).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            crate::popup_menu::DeferredMsg::Repost(msg) => {
                if msg.hwnd.is_invalid() {
                    let _ = PostThreadMessageW(
                        windows::Win32::System::Threading::GetCurrentThreadId(),
                        msg.message,
                        msg.wParam,
                        msg.lParam,
                    );
                } else if IsWindow(Some(msg.hwnd)).as_bool()
                    && PostMessageW(Some(msg.hwnd), msg.message, msg.wParam, msg.lParam).is_err()
                {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }
}

/// Shows `menu` from the message loop: `TrackPopupMenuEx` runs one of its
/// own, which must not run while a batch is applied or an event handled.
/// With icons not in memory, once they have loaded ([`ICON_WAIT`] at most):
/// loaded, they are in memory when [`show_popup`] asks for them.
pub(crate) fn popup(surface: &Surface, hwnd: HWND, menu: Popup) {
    let mut sources = Vec::new();
    MenuItem::each_icon(&menu.items, &mut |icon| sources.push(icon.clone()));
    let generation = surface.chrome.popup_gen.get().wrapping_add(1);
    surface.chrome.popup_gen.set(generation);
    let anchor = popup_screen_point(surface, hwnd, menu.at);
    *surface.chrome.popup.borrow_mut() = Some(menu);
    if sources.is_empty() {
        post_popup(hwnd);
        return;
    }
    let (_, scale) = popup_icon_size(anchor, hwnd);
    let waiting = Rc::new(Cell::new(sources.len()));
    let posted = Rc::new(Cell::new(false));
    let popup_gen = surface.chrome.popup_gen.clone();
    let loads = sources
        .iter()
        .filter_map(|source| {
            let waiting = waiting.clone();
            let posted = posted.clone();
            let popup_gen = popup_gen.clone();
            crate::image::load_menu_icon(surface, source, scale, move |_| {
                waiting.set(waiting.get() - 1);
                if waiting.get() == 0 && popup_gen.get() == generation && !posted.replace(true) {
                    post_popup(hwnd);
                }
            })
        })
        .collect();
    *surface.chrome.popup_icons.borrow_mut() = loads;
    if !posted.get() {
        crate::image::after(ICON_WAIT, move || {
            if popup_gen.get() == generation && !posted.replace(true) {
                post_popup(hwnd);
            }
        });
    }
}

/// The owner that showed the app's context menu went
/// (`DesktopCommand::ClosePopupMenu`, #4484): one still waiting to show does
/// not, one tracking ends with nothing chosen. A menu of the platform's own
/// (a text field's) is left alone.
pub(crate) fn close_app_popup(surface: &Surface) {
    let c = &surface.chrome;
    let waiting = c.popup.borrow().as_ref().is_some_and(|p| p.awaited);
    if waiting {
        c.popup_gen.set(c.popup_gen.get().wrapping_add(1));
        let popup = c.popup.borrow_mut().take();
        let icons = std::mem::take(&mut *c.popup_icons.borrow_mut());
        drop(popup);
        drop(icons);
    } else if c.tracking_app_popup.get() {
        c.app_popup_ended.set(true);
        crate::popup_menu::cancel();
        // SAFETY: ends the menu this thread tracks, the app's.
        let _ = unsafe { EndMenu() };
    }
}

/// An item of a menu of the platform's own ([`popup_actions`]).
pub(crate) enum LocalItem {
    /// A line between groups.
    Separator,
    /// An item.
    Item {
        /// Its role: the label and shortcut shown (the action does the
        /// work).
        role: Option<MenuRole>,
        /// A label of its own (else the role's).
        label: String,
        /// It can be chosen.
        enabled: bool,
        /// What choosing it does.
        action: Action,
    },
}

/// Shows a context menu of the platform's own (a text field's) at the
/// pointer.
pub(crate) fn popup_actions(surface: &Surface, items: Vec<LocalItem>) {
    popup_local(surface, items, PopupAnchor::Cursor, false, false);
}

/// Shows a context menu of the platform's own at `at` (in screen pixels), or
/// at the pointer; with `end`, `at` is its top-end corner (it opens towards
/// the left).
pub(crate) fn popup_actions_at(
    surface: &Surface,
    items: Vec<LocalItem>,
    at: Option<POINT>,
    end: bool,
) {
    let anchor = at.map_or(PopupAnchor::Cursor, PopupAnchor::Screen);
    popup_local(surface, items, anchor, end, false);
}

/// Shows an input's edit menu (`Command::OpenEditMenu`) at `at` (in screen
/// pixels); [`close_edit_menu`] closes it.
pub(crate) fn popup_edit_menu(surface: &Surface, items: Vec<LocalItem>, at: POINT) {
    popup_local(surface, items, PopupAnchor::Screen(at), false, true);
}

/// Closes the edit menu an input opened (`Command::CloseEditMenu`): one
/// still waiting to show does not, one tracking ends with nothing chosen.
/// Other menus are left alone.
pub(crate) fn close_edit_menu(surface: &Surface) {
    let c = &surface.chrome;
    let waiting = c.popup.borrow().as_ref().is_some_and(|p| p.edit_menu);
    if waiting {
        let popup = c.popup.borrow_mut().take();
        let icons = std::mem::take(&mut *c.popup_icons.borrow_mut());
        drop(popup);
        drop(icons);
    } else if c.tracking_edit_menu.get() {
        crate::popup_menu::cancel();
        // SAFETY: ends the menu this thread tracks, the input's.
        let _ = unsafe { EndMenu() };
    }
}

/// Whether an input's edit menu (`Command::OpenEditMenu`) is open or waiting
/// to open (`nsh_testing::agent::Native::system_menu_open`).
#[cfg(feature = "dev")]
pub(crate) fn edit_menu_open(surface: &Surface) -> bool {
    let c = &surface.chrome;
    c.tracking_edit_menu.get()
        || c.popup
            .try_borrow()
            .is_ok_and(|p| p.as_ref().is_some_and(|p| p.edit_menu))
}

fn popup_local(
    surface: &Surface,
    items: Vec<LocalItem>,
    at: PopupAnchor,
    end: bool,
    edit_menu: bool,
) {
    let mut actions = Vec::new();
    let items: Vec<MenuItem> = items
        .into_iter()
        .map(|item| match item {
            LocalItem::Separator => MenuItem::Separator,
            LocalItem::Item {
                role,
                label,
                enabled,
                action,
            } => {
                actions.push(action);
                MenuItem::Action(MenuAction {
                    id: actions.len() as u32,
                    label: match role {
                        Some(role) if label.is_empty() => {
                            surface.chrome.labels.borrow().label(role).to_owned()
                        }
                        _ => label,
                    },
                    shortcut: role.and_then(|r| r.shortcut(false)),
                    enabled,
                    checked: None,
                    role: None,
                    when: nsh_core::keymap::When::Always,
                    icon: None,
                    symbol: None,
                    destructive: false,
                    subtitle: None,
                })
            }
        })
        .collect();
    popup(
        surface,
        surface.hwnd(),
        Popup {
            items: items.into(),
            at,
            end,
            actions,
            area: None,
            awaited: false,
            edit_menu,
            tray: false,
        },
    );
}

/// A second activation while the menu loads its icons or tracks cannot
/// open another menu, so it must not run another before-open handler.
pub(crate) fn tray_menu_active(surface: &Surface) -> bool {
    let c = &surface.chrome;
    c.tray_menu.borrow().is_some() || c.popup.borrow().as_ref().is_some_and(|p| p.tray)
}

/// Shows the tray icon's menu at `at` (in screen pixels): its items are
/// reported as the app's context menus' are.
pub(crate) fn popup_tray(surface: &Surface, items: Arc<[MenuItem]>, at: POINT) {
    surface.chrome.context_area.take();
    popup(
        surface,
        surface.hwnd(),
        Popup {
            items,
            at: PopupAnchor::Screen(at),
            end: false,
            actions: Vec::new(),
            area: None,
            awaited: false,
            edit_menu: false,
            tray: true,
        },
    );
}

/// The app set the tray's menu to `items` (#5106). A tray menu waiting to
/// show shows them. An open one with the same shape (the same items and
/// submenus, in the same order) takes their ids, labels and states in
/// place, so what is chosen is what the app has now; one whose shape
/// changed closes, as it can no longer show what the app offers.
pub(crate) fn tray_changed(surface: &Surface, items: &Arc<[MenuItem]>) {
    let c = &surface.chrome;
    if let Some(popup) = c.popup.borrow_mut().as_mut().filter(|p| p.tray) {
        popup.items = items.clone();
    }
    let mut open = c.tray_menu.borrow_mut();
    let Some(open) = open.as_mut() else { return };
    if menu_shape(items) != open.shape {
        // SAFETY: ends the menu this thread tracks, the tray's.
        let _ = unsafe { EndMenu() };
        return;
    }
    let labels = c.labels.borrow();
    let mut actions = Vec::new();
    menu_actions(items, &mut actions);
    for (i, action) in actions.into_iter().enumerate() {
        let Some(entry) = open.entries.get_mut(i) else {
            break;
        };
        *entry = Entry {
            id: action.id,
            role: action.role,
        };
        let mut text = item_text(action, &labels);
        // SAFETY: a menu this thread tracks; its command `i + 1` is one
        // [`append`] numbered, wherever its submenu is. The text lives
        // through the call, which copies it.
        unsafe {
            let mut info = MENUITEMINFOW {
                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_STATE,
                ..Default::default()
            };
            if GetMenuItemInfoW(open.menu, i as u32 + 1, false, &mut info).is_err() {
                continue;
            }
            // The highlight and the default item stay as they are.
            let mut state = info.fState.0 & !(MFS_CHECKED.0 | MFS_DISABLED.0);
            if !action.enabled {
                state |= MFS_DISABLED.0;
            }
            if action.checked == Some(true) {
                state |= MFS_CHECKED.0;
            }
            let info = MENUITEMINFOW {
                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_STATE | MIIM_STRING,
                fState: MENU_ITEM_STATE(state),
                dwTypeData: windows::core::PWSTR(text.as_mut_ptr()),
                ..Default::default()
            };
            let _ = SetMenuItemInfoW(open.menu, i as u32 + 1, false, &info);
        }
    }
    #[cfg(feature = "dev")]
    if let Some(tracked) = c.tracked_popup.borrow_mut().as_mut() {
        *tracked = items.clone();
    }
    // The open menu's windows draw the new labels and states now.
    // SAFETY: a plain enumeration of this thread's windows; the callback
    // only reads their class and invalidates them.
    unsafe {
        let _ = EnumThreadWindows(
            windows::Win32::System::Threading::GetCurrentThreadId(),
            Some(invalidate_menu_window),
            LPARAM(0),
        );
    }
}

/// The app removed its tray icon: its waiting or open menu closes with nothing
/// chosen, as its items are no longer the app's.
pub(crate) fn tray_removed(surface: &Surface) {
    let c = &surface.chrome;
    if c.popup.borrow().as_ref().is_some_and(|p| p.tray) {
        c.popup.take();
        drop(c.popup_icons.take());
    }
    if c.tray_menu.borrow().is_some() {
        // SAFETY: ends the menu this thread tracks, the tray's.
        let _ = unsafe { EndMenu() };
    }
}

/// Invalidates `hwnd` if it is a menu's window (class `#32768`).
unsafe extern "system" fn invalidate_menu_window(hwnd: HWND, _: LPARAM) -> windows::core::BOOL {
    let mut class = [0u16; 16];
    // SAFETY: a window of this thread, a local buffer.
    let n = unsafe { GetClassNameW(hwnd, &mut class) };
    let menu_class = "#32768".encode_utf16();
    if class[..n.max(0) as usize].iter().copied().eq(menu_class) {
        // SAFETY: as above.
        let _ = unsafe { windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, true) };
    }
    true.into()
}

/// The items [`append`] numbers, in its order.
fn menu_actions<'a>(items: &'a [MenuItem], out: &mut Vec<&'a MenuAction>) {
    for item in items {
        match item {
            MenuItem::Separator => {}
            MenuItem::Action(action) => {
                if !unsupported(action.role) {
                    out.push(action);
                }
            }
            MenuItem::Submenu { items, .. } => menu_actions(items, out),
        }
    }
}

/// The shape of `items` as [`append`] makes them: an item, a submenu's
/// start and its end, in order (separators aside: commands go by id).
fn menu_shape(items: &[MenuItem]) -> Vec<u8> {
    fn walk(items: &[MenuItem], out: &mut Vec<u8>) {
        for item in items {
            match item {
                MenuItem::Separator => {}
                MenuItem::Action(action) => {
                    if !unsupported(action.role) {
                        out.push(0);
                    }
                }
                MenuItem::Submenu { items, .. } => {
                    out.push(1);
                    walk(items, out);
                    out.push(2);
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(items, &mut out);
    out
}

/// Quits the app, as its `quit` role: the windows close without asking
/// (`closeOnPress` is not read), then the message loop ends, also while a
/// tray icon would keep it running. It approves a pending quit request,
/// the session's end included.
pub(crate) fn quit(surface: &Surface) {
    crate::quit_request::answer(surface);
    crate::window_close::close(surface);
    // SAFETY: a plain call. The loop gets `WM_QUIT` only after the posted
    // close: the window closes first.
    unsafe { PostQuitMessage(0) };
}

fn toggle_maximize(hwnd: HWND) {
    if crate::window::is_full_screen(hwnd) {
        return;
    }
    let show = if zoomed(hwnd) {
        SW_RESTORE
    } else {
        SW_MAXIMIZE
    };
    // SAFETY: a plain call.
    let _ = unsafe { ShowWindow(hwnd, show) };
}

/// Carries out a window caption control action (`windowControl` view or
/// hidden title-bar button) on `hwnd`, honoring the window's attributes and
/// full-screen state. Returns `false` when the window has no shell or refuses
/// the action.
pub(crate) fn window_control(surface: &Surface, hwnd: HWND, control: WindowControl) -> bool {
    let Some(shell) = crate::window::shell(hwnd) else {
        return false;
    };
    let attrs = shell.attrs();
    match control {
        WindowControl::Minimize if attrs.minimizable => {
            set_hover(surface, hwnd, 0);
            // SAFETY: a plain call.
            let _ = unsafe { ShowWindow(hwnd, SW_MINIMIZE) };
            true
        }
        WindowControl::Maximize if attrs.can_maximize() && !crate::window::is_full_screen(hwnd) => {
            // Maximizing or restoring moves the caption buttons out from under
            // the cursor without delivering a non-client leave first; drop
            // hover immediately.
            set_hover(surface, hwnd, 0);
            toggle_maximize(hwnd);
            true
        }
        WindowControl::Close if attrs.closable => {
            // SAFETY: posting to a live window so closing does not re-enter
            // caller dispatch (including UIA Invoke).
            if unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok() {
                shell.close_caption.set(true);
                true
            } else {
                false
            }
        }
        _ => false,
    }
}

/// Window `hwnd` entered or left full screen: the menu bar and the title
/// bar's area follow (neither shows in full screen).
pub(crate) fn full_screen_changed(surface: &Surface, hwnd: HWND) {
    update_bar(surface, hwnd);
    update_area(surface, hwnd);
    crate::window::invalidate(hwnd);
    surface.invalidate();
}

// --- The app's title bar ----------------------------------------------------------------

// Explorer needs a physical pixel at an auto-hide edge to reveal the taskbar.
fn inset_auto_hide_bars(rect: &mut RECT) {
    use windows::Win32::UI::Shell::{ABM_GETAUTOHIDEBAREX, APPBARDATA, SHAppBarMessage};

    let mut monitor = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // The proposed rect can already be on the next monitor.
    // SAFETY: plain calls with a valid rect and a sized output struct.
    unsafe {
        let target = MonitorFromRect(rect, MONITOR_DEFAULTTONEAREST);
        if !GetMonitorInfoW(target, &mut monitor).as_bool() {
            return;
        }
    }
    inset_edges(rect, monitor.rcMonitor, |edge| {
        let mut data = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            uEdge: edge,
            rc: monitor.rcMonitor,
            ..Default::default()
        };
        // SAFETY: the query takes a sized APPBARDATA with the edge and monitor rect.
        unsafe { SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &mut data) != 0 }
    });
}

fn inset_edges(rect: &mut RECT, monitor: RECT, has_bar: impl Fn(u32) -> bool) {
    use windows::Win32::UI::Shell::{ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP};

    if rect.left <= monitor.left && has_bar(ABE_LEFT) {
        rect.left = monitor.left + 1;
    }
    if rect.top <= monitor.top && has_bar(ABE_TOP) {
        rect.top = monitor.top + 1;
    }
    if rect.right >= monitor.right && has_bar(ABE_RIGHT) {
        rect.right = monitor.right - 1;
    }
    if rect.bottom >= monitor.bottom && has_bar(ABE_BOTTOM) {
        rect.bottom = monitor.bottom - 1;
    }
}

/// `WM_NCCALCSIZE`: with the title bar hidden, the client area reaches the
/// window's top; without a frame, it is the whole window.
pub(crate) fn nc_calc_size(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    if wparam.0 == 0 {
        return None;
    }
    if frameless(hwnd) {
        // SAFETY: with `wparam` TRUE, `lparam` is the window's
        // NCCALCSIZE_PARAMS, valid for the message.
        unsafe {
            let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
            // A maximized window hangs off its monitor by its resize
            // border: the content stays on the monitor.
            if zoomed(hwnd) {
                let inset = frame_thickness(hwnd);
                let r = &mut params.rgrc[0];
                r.left += inset;
                r.top += inset;
                r.right -= inset;
                r.bottom -= inset;
                inset_auto_hide_bars(r);
            }
        }
        return Some(LRESULT(0));
    }
    if !hidden(hwnd) {
        return None;
    }
    // SAFETY: as above.
    unsafe {
        let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
        let top = params.rgrc[0].top;
        DefWindowProcW(hwnd, WM_NCCALCSIZE, wparam, lparam);
        // A maximized window hangs off its monitor by its resize border;
        // otherwise Windows 11 draws its border along the window's top edge,
        // over whatever is there: the app starts below it, so that its
        // title bar is all visible (and centered as laid out).
        let maximized = zoomed(hwnd);
        params.rgrc[0].top = top
            + if maximized {
                frame_thickness(hwnd)
            } else {
                top_border(hwnd)
            };
        if maximized {
            inset_auto_hide_bars(&mut params.rgrc[0]);
        }
    }
    Some(LRESULT(0))
}

/// Fit a frameless window's maximized position to the target work area.
/// Windows has already adjusted its proposed rectangle for the target
/// monitor by `WM_WINDOWPOSCHANGING`. The outer rectangle includes the frame
/// border that `WM_NCCALCSIZE` insets when maximized.
pub(crate) fn fit_maximized_frame(hwnd: HWND, pos: &mut WINDOWPOS) {
    if pos.flags.contains(SWP_NOSIZE) || !zoomed(hwnd) || !frameless(hwnd) {
        return;
    }
    let no_move = pos.flags.contains(SWP_NOMOVE);
    let mut monitor = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain calls with local input and output rectangles.
    let ok = unsafe {
        let m = if no_move {
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
        } else {
            let proposed = RECT {
                left: pos.x,
                top: pos.y,
                right: pos.x + pos.cx,
                bottom: pos.y + pos.cy,
            };
            MonitorFromRect(&proposed, MONITOR_DEFAULTTONEAREST)
        };
        GetMonitorInfoW(m, &mut monitor).as_bool()
    };
    if !ok {
        return;
    }
    let work = monitor.rcWork;
    let inset = frame_thickness(hwnd);
    if !no_move {
        pos.x = work.left - inset;
        pos.y = work.top - inset;
    }
    pos.cx = work.right - work.left + inset * 2;
    pos.cy = work.bottom - work.top + inset * 2;
}

/// What the system's frame of `hwnd` leaves invisible around a window in
/// the normal mode, in pixels (left, top, right, bottom): its resize
/// borders past the visible one, on every side but the top. A window
/// without the system's frame has none.
pub(crate) fn invisible_frame(hwnd: HWND) -> crate::window_state::Margins {
    if frameless(hwnd) {
        return (0, 0, 0, 0);
    }
    let side = (frame_thickness(hwnd) - top_border(hwnd)).max(0);
    (side, 0, side, side)
}

/// The visible border the system draws along a window's top edge, in
/// pixels (Windows 11; 0 where there is none).
fn top_border(hwnd: HWND) -> i32 {
    use windows::Win32::Graphics::Dwm::{
        DWMWA_VISIBLE_FRAME_BORDER_THICKNESS, DwmGetWindowAttribute,
    };
    let mut thickness: u32 = 0;
    // SAFETY: a u32 out value, as the attribute is.
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_VISIBLE_FRAME_BORDER_THICKNESS,
            &mut thickness as *mut u32 as *mut _,
            std::mem::size_of::<u32>() as u32,
        )
    }
    .is_ok();
    if ok { thickness.min(8) as i32 } else { 0 }
}

/// The drawn caption button at `(x, y)` (points) of window `hwnd`, as its
/// hit test code.
fn caption_at(surface: &Surface, hwnd: HWND, x: f32, y: f32) -> Option<u32> {
    let attrs = framed_attrs(hwnd).filter(|a| a.hidden_title_bar())?;
    let (top, bottom, right) = caption_band(hwnd);
    if !(top..bottom).contains(&y) {
        return None;
    }
    let from_right = client_width(surface, hwnd) - right - x;
    if from_right < 0.0 {
        return None;
    }
    let i = (from_right / BUTTON_WIDTH).floor() as usize;
    crate::shell::caption_buttons(&attrs).get(i).copied()
}

/// `WM_NCHITTEST`: what the pointer is over, for the system to move,
/// resize and snap the window by. In order: a click-through window is
/// not there; the system's borders; a frameless window's own border and a
/// hidden title bar's top border; the drawn caption buttons; the views
/// marked `windowResize`, `windowControl` and `windowDrag`.
pub(crate) fn nc_hit_test(surface: &Surface, hwnd: HWND, lparam: LPARAM) -> Option<LRESULT> {
    let attrs = crate::window::shell(hwnd)
        .map(|s| s.attrs())
        .unwrap_or_default();
    if attrs.click_through {
        return Some(LRESULT(HTTRANSPARENT as isize));
    }
    let result = |code: u32| {
        Some(LRESULT(
            crate::shell::allowed(code, &attrs, zoomed(hwnd)) as isize
        ))
    };
    // SAFETY: default handling finds the non-client resize borders.
    let default = unsafe { DefWindowProcW(hwnd, WM_NCHITTEST, WPARAM(0), lparam) }.0 as u32;
    if default != HTCLIENT {
        return result(default);
    }
    let mut p = POINT {
        x: (lparam.0 & 0xFFFF) as i16 as i32,
        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    };
    // SAFETY: a plain call with a local value.
    let _ = unsafe { windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut p) };
    let scale = scale_of(surface, hwnd);
    let (x, y) = (p.x as f32 / scale, p.y as f32 / scale);
    let border = frame_thickness(hwnd);
    if frameless(hwnd) && attrs.resizable && !zoomed(hwnd) {
        let mut client = RECT::default();
        // SAFETY: a query with a local out value.
        let _ = unsafe { GetClientRect(hwnd, &mut client) };
        if let Some(code) = crate::shell::border_code(p, (client.right, client.bottom), border) {
            return result(code);
        }
    }
    if hidden(hwnd) {
        if attrs.resizable && !zoomed(hwnd) && p.y < border {
            let mut client = RECT::default();
            // SAFETY: a query with a local out value.
            let _ = unsafe { GetClientRect(hwnd, &mut client) };
            let code = if p.x < border * 2 {
                HTTOPLEFT
            } else if p.x >= client.right - border * 2 {
                HTTOPRIGHT
            } else {
                HTTOP
            };
            return result(code);
        }
        if let Some(code) = caption_at(surface, hwnd, x, y) {
            return Some(LRESULT(code as isize));
        }
    }
    Some(LRESULT(
        view_code(surface, &attrs, zoomed(hwnd), x, y) as isize
    ))
}

/// What the app's views answer to a hit test at `(x, y)` (client points):
/// the code of a view marked `windowResize`, `windowControl` or
/// `windowDrag` there, when the window lets the user do it, else the
/// client area's.
fn view_code(surface: &Surface, attrs: &crate::shell::Attrs, zoomed: bool, x: f32, y: f32) -> u32 {
    let code = match crate::input::window_part(surface, x, y) {
        Some(crate::input::WindowPart::Resize(edge)) => crate::shell::edge_code(edge),
        Some(crate::input::WindowPart::Control(control)) => {
            crate::shell::control_code(control, attrs)
        }
        Some(crate::input::WindowPart::Drag) => HTCAPTION,
        None => HTCLIENT,
    };
    crate::shell::allowed(code, attrs, zoomed)
}

/// The `SetTimer` id of [`Mouse::Recheck`] on a window.
pub(crate) const RECHECK_TIMER: usize = 0x4e53_484c;

/// How long [`Mouse::Recheck`] waits, in milliseconds. `WM_TIMER` comes
/// only once no input is queued, so the moves still waiting are handled
/// first and the system's tracking has caught up with them.
const RECHECK_MS: u32 = 16;

/// Window `hwnd`'s mouse leave tracking. Windows tracks the client and the
/// non-client area for leaves apart (`TrackMouseEvent`'s `TME_LEAVE`
/// without and with `TME_NONCLIENT`), and a view marked `windowDrag`,
/// `windowControl` or `windowResize` is non-client area inside the app's
/// content (`HTCAPTION`, `HTCLOSE`, `HTLEFT`, ...): a leave only says that
/// the pointer left one area, and arrives after the other area's moves.
/// [`Tracking::step`] decides what each message does over this plain data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tracking {
    /// `WM_MOUSELEAVE` is armed.
    client: bool,
    /// `WM_NCMOUSELEAVE` is armed, at this hit test code: Windows may end
    /// the tracking when the code changes, so a move at another code arms
    /// it again.
    nc: Option<u32>,
    /// The views heard the pointer over the app's content last (a move),
    /// not a leave: only then does a leave tell them anything.
    hovered: bool,
    /// The views heard the non-client area's moves last (a view answering
    /// as the frame): its leave ends their hover.
    view_hover: bool,
    /// The system held the pointer (its move or size loop, or a press on a
    /// drag region the views have not heard) and let it go: the next
    /// recheck tells the views where it is, whatever they heard before,
    /// unless a move does first. The hover may have moved to another view
    /// of the same area meanwhile (a snap put a `windowControl` view under
    /// the pointer, a held press slid onto another view in the drag
    /// region), with no move dispatched.
    deferred: bool,
}

/// A mouse message of the window, as [`Tracking::step`] takes it.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Mouse {
    /// `WM_MOUSEMOVE`; `content`: at the app's content
    /// ([`client_point_is_content`]).
    ClientMove { content: bool },
    /// `WM_NCMOUSEMOVE` at hit test code `code`; `on_view`: over a view of
    /// the app's that answers as the frame.
    NcMove { code: u32, on_view: bool },
    /// `WM_MOUSELEAVE`.
    ClientLeave,
    /// `WM_NCMOUSELEAVE`.
    NcLeave,
    /// [`RECHECK_TIMER`]: a leave kept the views hovered with neither area
    /// tracked, or a hold ended ([`Tracking::deferred`]).
    Recheck,
    /// The system's move or size loop ended, or a held press on a drag
    /// region did ([`hold_ended`]).
    HoldEnded,
}

/// The area `TrackMouseEvent` is asked to track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Area {
    Client,
    NonClient,
}

/// What the views hear of a mouse message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Heard {
    Nothing,
    /// A move: at a move message's point, or where a leave's or a
    /// recheck's look found the pointer.
    Here,
    /// The pointer left the app's content.
    Left,
}

/// What handling a mouse message asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Step {
    /// Arm the leave of this area.
    track: Option<Area>,
    heard: Heard,
    /// Start [`RECHECK_TIMER`].
    recheck_later: bool,
    /// The look is the first after a hold ([`Tracking::deferred`]).
    after_hold: bool,
}

impl Tracking {
    /// Handles `mouse`; `held`: the system holds the pointer (its move or
    /// size loop runs, or a press on a drag region holds the capture). A
    /// leave looks where the pointer is now (`content`: its hit test code
    /// when it is over the app's content, asked only when needed): over
    /// the content the views hear a move there, unless they are hovered in
    /// that area already (its move told them), anywhere else a leave. A
    /// leave never arms tracking: `TrackMouseEvent` posts a leave at once
    /// when the system does not have the pointer in the area yet (it has
    /// not taken the moves still queued), and leaves are retrieved before
    /// input, so they would follow one another. A leave that keeps the
    /// hover with neither area tracked asks for [`Mouse::Recheck`], which
    /// runs after the queued input and arms the area the pointer is in or
    /// ends the hover: the hover never outlasts the pointer. While the
    /// system holds the pointer (`held`, asked of leaves and rechecks
    /// only), the views heard no press, and its move or size loop ends
    /// whatever tracking is armed at once: leaves and rechecks then do
    /// nothing, and [`Mouse::HoldEnded`] looks once afterwards.
    fn step(&mut self, mouse: Mouse, held: bool, content: impl FnOnce() -> Option<u32>) -> Step {
        let mut step = Step {
            track: None,
            heard: Heard::Nothing,
            recheck_later: false,
            after_hold: false,
        };
        if matches!(mouse, Mouse::ClientMove { .. } | Mouse::NcMove { .. }) {
            // The move tells the views where the pointer is.
            self.deferred = false;
        }
        match mouse {
            Mouse::ClientMove { content } => {
                if !self.client {
                    self.client = true;
                    step.track = Some(Area::Client);
                }
                // The client area's tracking ends this hover now.
                self.view_hover = false;
                step.heard = if content {
                    Heard::Here
                } else {
                    // A window that cannot be moved: its title bar's moves
                    // leave once, then nothing.
                    self.leave()
                };
                self.hovered = content;
                return step;
            }
            Mouse::NcMove { code, on_view } => {
                if self.nc != Some(code) {
                    self.nc = Some(code);
                    step.track = Some(Area::NonClient);
                }
                step.heard = if on_view {
                    self.hovered = true;
                    Heard::Here
                } else if self.view_hover {
                    self.leave()
                } else {
                    Heard::Nothing
                };
                self.view_hover = on_view;
                return step;
            }
            Mouse::ClientLeave => {
                self.client = false;
                if held {
                    return step;
                }
                step.heard = self.look(true, content());
            }
            Mouse::NcLeave => {
                self.nc = None;
                if held {
                    return step;
                }
                // Kept for the look: one finding the pointer on a view
                // still (the system ended a recheck's tracking at once)
                // tells the views nothing new.
                let owned = self.view_hover;
                // A leave of an area the views are not hovered in has
                // nothing to end while the client area is tracked: its leave
                // will.
                if owned || !self.client {
                    step.heard = self.look(owned, content());
                }
            }
            Mouse::Recheck => {
                if held {
                    return step;
                }
                if std::mem::take(&mut self.deferred) {
                    step.after_hold = true;
                    match content() {
                        Some(code) => {
                            step.track = self.arm(code);
                            self.hovered = true;
                            self.view_hover = code != HTCLIENT;
                            step.heard = Heard::Here;
                        }
                        None => step.heard = self.leave(),
                    }
                    return step;
                }
                // A move came meanwhile: its area's leave ends the hover.
                if self.client || self.nc.is_some() {
                    return step;
                }
                match content() {
                    Some(code) => {
                        step.track = Some(if code == HTCLIENT {
                            self.client = true;
                            Area::Client
                        } else {
                            self.nc = Some(code);
                            Area::NonClient
                        });
                        step.heard = self.look(true, Some(code));
                    }
                    None => step.heard = self.look(true, None),
                }
                return step;
            }
            Mouse::HoldEnded => {
                // Looked at once the queued input is handled: a move the
                // system makes as it lets the pointer go comes first and
                // tells the views itself. Ended twice (the loop's end, then
                // the press's), it still reports once.
                self.deferred = true;
                step.recheck_later = true;
                return step;
            }
        }
        step.recheck_later = self.hovered && !self.client && self.nc.is_none();
        step
    }

    /// Arms the area of hit test code `code` unless it is armed there.
    fn arm(&mut self, code: u32) -> Option<Area> {
        if code == HTCLIENT {
            (!std::mem::replace(&mut self.client, true)).then_some(Area::Client)
        } else {
            (self.nc.replace(code) != Some(code)).then_some(Area::NonClient)
        }
    }

    /// Forgets what the views heard (the app restarted with new views): the
    /// next look tells them.
    fn forget(&mut self) {
        self.hovered = false;
        self.view_hover = false;
        self.deferred = false;
    }

    /// The views hear a leave if they were hovered.
    fn leave(&mut self) -> Heard {
        self.view_hover = false;
        if std::mem::take(&mut self.hovered) {
            Heard::Left
        } else {
            Heard::Nothing
        }
    }

    /// A leave's or a recheck's look at where the pointer is: `owned`, the
    /// leave is of the area the views were hovered in; one that is not only
    /// ends a hover (the area the pointer is in reports its own moves).
    fn look(&mut self, owned: bool, content: Option<u32>) -> Heard {
        let Some(code) = content else {
            return self.leave();
        };
        if !owned {
            return Heard::Nothing;
        }
        let view = code != HTCLIENT;
        // Hovered in this area already: the move there told the views, and
        // a recheck whose tracking the system ended at once finds the same.
        let known = self.hovered && self.view_hover == view;
        self.hovered = true;
        self.view_hover = view;
        if known { Heard::Nothing } else { Heard::Here }
    }
}

/// Runs mouse message `mouse` of window `hwnd` through its leave tracking
/// ([`Tracking::step`]) and does what it asks. The views hear a leave's
/// and a recheck's outcome here, at the pointer, with the buttons held; a
/// move's handler reports the move at its own point by the [`Heard`]
/// returned.
pub(crate) fn track(surface: &Rc<Surface>, hwnd: HWND, mouse: Mouse) -> Heard {
    let Some(cell) = crate::window::tracking(hwnd) else {
        return Heard::Nothing;
    };
    let looks = matches!(mouse, Mouse::ClientLeave | Mouse::NcLeave | Mouse::Recheck);
    // Asked before the tracking is read: finding a held press stale ends
    // the hold, which the tracking records.
    let held = looks && held(surface, hwnd);
    let mut tracking = cell.get();
    let mut at = None;
    let step = tracking.step(mouse, held, || {
        at = content_under_pointer(surface, hwnd);
        at.map(|(_, code)| code)
    });
    cell.set(tracking);
    apply(hwnd, step);
    if looks {
        let at = match step.heard {
            Heard::Here => at.map(|(position, _)| position),
            Heard::Left => None,
            Heard::Nothing => return step.heard,
        };
        if step.after_hold {
            crate::window::hold_pointer(surface, hwnd, at);
        } else {
            crate::window::nc_pointer(surface, at);
        }
    }
    step.heard
}

/// Whether the system holds a window's pointer ([`hold`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hold {
    Held,
    Free,
    /// A press on a drag region is held, but its button went up with no
    /// release or capture change reaching the window (it lost the
    /// foreground while pressed: Alt+Tab, the Windows key, a UAC prompt).
    Stale,
}

/// Whether the system holds a window's pointer, from its state: `sizing`,
/// its move or size loop runs; `press`, a press on a drag region holds
/// the capture ([`hold_press`]); `primary_down`, the primary button is
/// down now; `input_queued`, mouse button or key input waits in the
/// thread's queue (perhaps the press's release).
fn hold(sizing: bool, press: bool, primary_down: bool, input_queued: bool) -> Hold {
    if sizing {
        Hold::Held
    } else if !press {
        Hold::Free
    } else if primary_down || input_queued {
        // A release still queued ends the press itself, with its click: the
        // button's state now is ahead of the queue.
        Hold::Held
    } else {
        Hold::Stale
    }
}

/// Window `hwnd` holds a press on a drag region ([`hold_press`]).
fn press_held(surface: &Surface, hwnd: HWND) -> bool {
    surface
        .input
        .window_press
        .borrow()
        .as_ref()
        .is_some_and(|p| p.hwnd == hwnd)
}

/// The system holds window `hwnd`'s pointer ([`Hold`]): a press the views
/// never heard, so leaves and rechecks wait for its end. A stale press is
/// let go here, or hover would wait for it forever.
fn held(surface: &Surface, hwnd: HWND) -> bool {
    let sizing = crate::window::shell(hwnd).is_some_and(|s| s.sizing.get());
    let press = press_held(surface, hwnd);
    let (down, queued) = if press && !sizing {
        // `GetInputState` rather than `GetQueueStatus`, which would clear
        // the queue's "new input" state a host's `MsgWaitForMultipleObjects`
        // waits on.
        // SAFETY: a plain query of this thread's queue.
        let queued = unsafe { GetInputState() }.as_bool();
        (crate::window::primary_down(), queued)
    } else {
        (false, false)
    };
    match hold(sizing, press, down, queued) {
        Hold::Held => true,
        Hold::Free => false,
        Hold::Stale => {
            press_lost(surface, hwnd);
            false
        }
    }
}

/// Window `hwnd`'s held press is over without its release (the window
/// lost the foreground, or the press went stale): forgotten, the capture
/// let go, and the hold ended.
pub(crate) fn press_lost(surface: &Surface, hwnd: HWND) {
    if surface.chrome.nc_rbutton.get() == Some(hwnd) {
        surface.chrome.nc_rbutton.set(None);
    }
    if let Some(shell) = crate::window::shell(hwnd)
        && shell.pressed.replace(0) != 0
    {
        invalidate_buttons(surface, hwnd);
    }
    if take_press(surface, hwnd).is_none() {
        return;
    }
    // SAFETY: plain calls; only this window's own capture is released.
    if unsafe { GetCapture() } == hwnd {
        let _ = unsafe { ReleaseCapture() };
    }
    hold_ended(hwnd);
}

/// The app stopped (its views are gone): its held press is forgotten, and
/// what the views heard of the pointer with it.
pub(crate) fn reset_hover(surface: &Surface) {
    surface.chrome.nc_rbutton.set(None);
    let press = surface.input.window_press.borrow_mut().take();
    for hwnd in press.map(|p| p.hwnd).into_iter().chain([surface.hwnd()]) {
        if let Some(cell) = crate::window::tracking(hwnd) {
            let mut tracking = cell.get();
            tracking.forget();
            cell.set(tracking);
        }
    }
}

/// The system let window `hwnd`'s pointer go ([`held`] ended): what it
/// did meanwhile is looked at once, after the queued input.
pub(crate) fn hold_ended(hwnd: HWND) {
    let Some(cell) = crate::window::tracking(hwnd) else {
        return;
    };
    let mut tracking = cell.get();
    let step = tracking.step(Mouse::HoldEnded, false, || None);
    cell.set(tracking);
    apply(hwnd, step);
}

/// Arms the tracking and starts the timer `step` asks for.
fn apply(hwnd: HWND, step: Step) {
    if let Some(area) = step.track {
        let mut track = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: match area {
                Area::Client => TME_LEAVE,
                Area::NonClient => TME_LEAVE | TME_NONCLIENT,
            },
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        // SAFETY: a valid structure for this window.
        let _ = unsafe { TrackMouseEvent(&mut track) };
    }
    if step.recheck_later {
        // SAFETY: a timer on this live window; set again, it starts over.
        unsafe { SetTimer(Some(hwnd), RECHECK_TIMER, RECHECK_MS, None) };
    }
}

/// `WM_TIMER` of window `hwnd`: true when it was [`RECHECK_TIMER`]'s,
/// which runs once.
pub(crate) fn recheck_timer(surface: &Rc<Surface>, hwnd: HWND, timer: usize) -> bool {
    if timer != RECHECK_TIMER {
        return false;
    }
    // SAFETY: this window's own timer.
    let _ = unsafe { KillTimer(Some(hwnd), RECHECK_TIMER) };
    track(surface, hwnd, Mouse::Recheck);
    true
}

/// A client mouse message at `lparam` (client pixels) of window `hwnd` is
/// at the app's content: inside the client area, or anywhere while the
/// window holds the capture (a drag that left it). A window that cannot
/// be moved answers its system title bar as the client area
/// ([`crate::shell::allowed`]), so its moves there come above it.
pub(crate) fn client_point_is_content(hwnd: HWND, lparam: LPARAM) -> bool {
    let p = POINT {
        x: (lparam.0 & 0xFFFF) as i16 as i32,
        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    };
    // SAFETY: a plain query.
    in_client(p, client_rect(hwnd)) || unsafe { GetCapture() } == hwnd
}

/// Where the pointer is now (client points) with the window's hit test code
/// there, when it is over the app's content in window `hwnd`: not over
/// another window, a border, the system's title bar or a drawn caption
/// button.
fn content_under_pointer(surface: &Surface, hwnd: HWND) -> Option<((f32, f32), u32)> {
    let mut p = POINT::default();
    // SAFETY: a query with a local out value.
    unsafe { GetCursorPos(&mut p) }.ok()?;
    // SAFETY: a plain query of the window at a point.
    if unsafe { WindowFromPoint(p) } != hwnd {
        return None;
    }
    let packed = LPARAM(((p.x as u16 as u32) | ((p.y as u16 as u32) << 16)) as isize);
    // The window's own answer, as the system gets it: an embedded view has
    // no frame of its own, so it is all client area whatever its views are
    // marked.
    // SAFETY: a message sent to a live window of this thread, the one whose
    // message is being handled; its procedure answers hit tests reentrantly.
    let code = unsafe { SendMessageW(hwnd, WM_NCHITTEST, None, Some(packed)) }.0 as u32;
    let client = client_rect(hwnd);
    // SAFETY: a plain call with a local value.
    unsafe { windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut p) }
        .ok()
        .ok()?;
    let scale = scale_of(surface, hwnd);
    let at = (p.x as f32 / scale, p.y as f32 / scale);
    let drawn = caption_at(surface, hwnd, at.0, at.1).is_some();
    let view = frame_view(surface, hwnd, code, at);
    content_hit(code, view, drawn, in_client(p, client)).then_some((at, code))
}

/// What the app's views answer at `at` (client points) in window `hwnd`,
/// for a point the window answers with hit test code `code` inside its
/// client area: a caption or a button is a view's own code (the window's
/// frame answers those only above the client area, and the drawn caption
/// buttons are told apart by the caller); a border's code needs a look at
/// the views, since the window's own border answers it as well as a
/// `windowResize` view; any other code is no view's.
fn frame_view(surface: &Surface, hwnd: HWND, code: u32, at: (f32, f32)) -> u32 {
    match code {
        HTCAPTION | HTMINBUTTON | HTMAXBUTTON | HTCLOSE => code,
        HTLEFT | HTRIGHT | HTTOP | HTTOPLEFT | HTTOPRIGHT | HTBOTTOM | HTBOTTOMLEFT
        | HTBOTTOMRIGHT => frame_view_code(surface, hwnd, at),
        _ => HTCLIENT,
    }
}

/// [`view_code`] at `at` (client points) in window `hwnd`.
fn frame_view_code(surface: &Surface, hwnd: HWND, at: (f32, f32)) -> u32 {
    let attrs = crate::window::shell(hwnd)
        .map(|s| s.attrs())
        .unwrap_or_default();
    view_code(surface, &attrs, zoomed(hwnd), at.0, at.1)
}

/// A point with hit test code `code` is over the app's content: the client
/// area, or a view of the app's answering as the frame (`windowDrag`,
/// `windowControl`, `windowResize`), whose code is `view` ([`view_code`]).
/// The window's own borders answer the same codes as a `windowResize` view
/// and the system's title bar as a `windowDrag` or `windowControl` one, so
/// the code must be the view's, inside the client area; the drawn caption
/// buttons are no views of the app's.
fn content_hit(code: u32, view: u32, drawn_caption: bool, in_client: bool) -> bool {
    in_client && !drawn_caption && (code == HTCLIENT || code == view)
}

/// `p` (client pixels) is inside the client area `client`.
fn in_client(p: POINT, client: RECT) -> bool {
    (client.left..client.right).contains(&p.x) && (client.top..client.bottom).contains(&p.y)
}

fn is_button(code: u32) -> bool {
    matches!(code, HTMINBUTTON | HTMAXBUTTON | HTCLOSE)
}

fn button_control(code: u32) -> Option<WindowControl> {
    match code {
        HTMINBUTTON => Some(WindowControl::Minimize),
        HTMAXBUTTON => Some(WindowControl::Maximize),
        HTCLOSE => Some(WindowControl::Close),
        _ => None,
    }
}

fn set_hover(surface: &Surface, hwnd: HWND, code: u32) {
    if let Some(shell) = crate::window::shell(hwnd)
        && shell.hover.replace(code) != code
    {
        invalidate_buttons(surface, hwnd);
    }
}

/// Where window `hwnd`'s drawn caption buttons are, in its DIPs: across
/// the right of its title bar, `width` points wide.
fn buttons_area(area: Edges<Points>, width: f32) -> crate::view::WindowRect {
    crate::view::WindowRect {
        left: width - area.right.0,
        top: 0.0,
        right: width,
        bottom: area.top.0,
    }
}

/// Asks for window `hwnd`'s caption buttons to be drawn again (a hover or
/// press changed), and nothing else of it.
fn invalidate_buttons(surface: &Surface, hwnd: HWND) {
    let area = buttons_area(title_bar_area(hwnd), client_width(surface, hwnd));
    if crate::app_window::invalidate_area(surface, hwnd, area) {
        return;
    }
    if hwnd == surface.hwnd() {
        surface.invalidate_area(area);
    } else {
        crate::window::invalidate(hwnd);
        surface.invalidate();
    }
}

/// Non-client mouse messages over the caption buttons, drawn or the app's
/// (`windowControl`): their presses are carried out here, never by
/// `DefWindowProc`, which would draw Windows 95's buttons. The views of the
/// app's title bar hear the pointer move over them (their hover styles).
pub(crate) fn nc_mouse(
    surface: &Rc<Surface>,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    let shell = crate::window::shell(hwnd)?;
    // A left press on the frame activates a focusable window, as the system's
    // non-client path does for the parts Windows handles. NSH carries out
    // these presses itself, so it must do this too: otherwise a click from
    // another app deactivates that app and leaves no foreground window, and
    // this window never comes to the front. The app hears a title-bar press
    // only on release, which is far too late.
    // SAFETY: plain calls on this live window.
    if msg == WM_NCLBUTTONDOWN
        && shell.attrs().focusable
        && unsafe { GetForegroundWindow() } != hwnd
    {
        let _ = unsafe { SetForegroundWindow(hwnd) };
    }
    let code = wparam.0 as u32;
    let mut p = POINT {
        x: (lparam.0 & 0xFFFF) as i16 as i32,
        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    };
    // SAFETY: a plain call with a local value.
    let _ = unsafe { windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut p) };
    let scale = scale_of(surface, hwnd);
    let (x, y) = (p.x as f32 / scale, p.y as f32 / scale);
    let drawn = caption_at(surface, hwnd, x, y).is_some();
    match msg {
        WM_NCMOUSEMOVE => {
            set_hover(
                surface,
                hwnd,
                if is_button(code) && drawn { code } else { 0 },
            );
            // Over the views of the app's that answer as the frame (not the
            // drawn buttons, not the window's borders): they hear it as the
            // client area's moves. The system's title bar answers with the
            // same codes, above the client area: no view is there.
            let inside = in_client(p, client_rect(hwnd));
            let view = if inside && !drawn {
                frame_view(surface, hwnd, code, (x, y))
            } else {
                HTCLIENT
            };
            let on_view = content_hit(code, view, drawn, inside);
            match track(surface, hwnd, Mouse::NcMove { code, on_view }) {
                Heard::Here => crate::window::nc_pointer(surface, Some((x, y))),
                Heard::Left => crate::window::nc_pointer(surface, None),
                Heard::Nothing => {}
            }
            None
        }
        WM_NCMOUSELEAVE => {
            shell.pressed.set(0);
            set_hover(surface, hwnd, 0);
            track(surface, hwnd, Mouse::NcLeave);
            None
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if is_button(code) => {
            shell.pressed.set(code);
            invalidate_buttons(surface, hwnd);
            Some(LRESULT(0))
        }
        WM_NCLBUTTONDOWN if code == HTCAPTION && !crate::window::from_touch() => {
            hold_press(surface, hwnd, (p.x, p.y), (x, y), lparam)
        }
        WM_NCRBUTTONDOWN | WM_NCRBUTTONDBLCLK => {
            if code == HTCAPTION && !crate::window::from_touch() {
                nc_context_menu(surface, hwnd, (x, y))
            } else {
                if surface.chrome.nc_rbutton.get() == Some(hwnd) {
                    surface.chrome.nc_rbutton.set(None);
                }
                None
            }
        }
        WM_NCRBUTTONUP => nc_context_menu_up(surface, hwnd),
        WM_NCLBUTTONUP => {
            if is_button(code) {
                if shell.pressed.replace(0) == code
                    && let Some(control) = button_control(code)
                {
                    let _ = window_control(surface, hwnd, control);
                }
                crate::window::invalidate(hwnd);
                surface.invalidate();
                Some(LRESULT(0))
            } else {
                if shell.pressed.replace(0) != 0 {
                    invalidate_buttons(surface, hwnd);
                }
                None
            }
        }
        _ => None,
    }
}

/// `WM_NCRBUTTONDOWN` / `WM_NCRBUTTONDBLCLK` on `HTCAPTION` at `at`
/// (client points): when an app `windowDrag` view sits there and handles a
/// context menu, deliver it and remember `hwnd` so the paired
/// `WM_NCRBUTTONUP` is consumed instead of letting `DefWindowProc` open the
/// system title-bar menu. Plain drag regions with no listener return `None`
/// so the system window menu keeps working.
fn nc_context_menu(surface: &Rc<Surface>, hwnd: HWND, at: (f32, f32)) -> Option<LRESULT> {
    surface.chrome.nc_rbutton.set(None);
    crate::input::drag_view(surface, at.0, at.1)?;
    if crate::input::context_menu(surface, at.0, at.1, crate::window::modifiers()) {
        surface.chrome.nc_rbutton.set(Some(hwnd));
        Some(LRESULT(0))
    } else {
        None
    }
}

/// Consumes `WM_NCRBUTTONUP` when [`nc_context_menu`] handled the
/// corresponding right-button press on `hwnd`.
fn nc_context_menu_up(surface: &Surface, hwnd: HWND) -> Option<LRESULT> {
    if surface.chrome.nc_rbutton.get() == Some(hwnd) {
        surface.chrome.nc_rbutton.set(None);
        Some(LRESULT(0))
    } else {
        None
    }
}

/// A primary press on a view of the app's that drags the window
/// (`windowDrag`), held with the mouse captured until it moves past the
/// system's drag rectangle (the window's move) or is released (a click
/// the app gets). `DefWindowProc` would start the move on the press
/// itself and keep the release, so a press outside an open overlay on
/// such a view would never reach the app.
pub(crate) struct WindowPress {
    hwnd: HWND,
    /// Where it went down, in client pixels: the drag rectangle's center.
    pixels: (i32, i32),
    /// The same in client points: where the click goes down.
    at: (f32, f32),
    /// `WM_NCLBUTTONDOWN`'s `lparam` (screen pixels), for the move.
    screen: LPARAM,
    /// The innermost view it went down on.
    view: crate::view::NshView,
}

/// `WM_NCLBUTTONDOWN` on `HTCAPTION` at `pixels` / `at` (client pixels /
/// points): held when a view of the app's that drags the window is there;
/// `None` for the system's title bar, which moves the window at once.
fn hold_press(
    surface: &Surface,
    hwnd: HWND,
    pixels: (i32, i32),
    at: (f32, f32),
    screen: LPARAM,
) -> Option<LRESULT> {
    let view = crate::input::drag_view(surface, at.0, at.1)?;
    // SAFETY: a plain call on this window.
    unsafe { SetCapture(hwnd) };
    *surface.input.window_press.borrow_mut() = Some(WindowPress {
        hwnd,
        pixels,
        at,
        screen,
        view,
    });
    Some(LRESULT(0))
}

#[cfg(test)]
pub(crate) fn set_window_press_for_test(surface: &Surface, view: crate::view::NshView) {
    *surface.input.window_press.borrow_mut() = Some(WindowPress {
        hwnd: HWND::default(),
        pixels: (0, 0),
        at: (0.0, 0.0),
        screen: LPARAM(0),
        view,
    });
}

/// Takes window `hwnd`'s held press, if any.
fn take_press(surface: &Surface, hwnd: HWND) -> Option<WindowPress> {
    let mut held = surface.input.window_press.borrow_mut();
    if held.as_ref().is_some_and(|p| p.hwnd == hwnd) {
        held.take()
    } else {
        None
    }
}

/// Whether a press at `from` moved to `at` (client pixels) has left the
/// system's drag rectangle of half-size `slop` (`SM_CXDRAG`, `SM_CYDRAG`,
/// as `DragDetect` uses).
fn past_drag_rect(from: (i32, i32), at: (i32, i32), slop: (i32, i32)) -> bool {
    (at.0 - from.0).abs() > slop.0 || (at.1 - from.1).abs() > slop.1
}

/// Where the window's top-left corner `origin` (screen pixels) moves before
/// `SC_MOVE | HTCAPTION` starts: `SC_MOVE` anchors at the cursor where its
/// modal loop begins, so moving the window by the pointer's offset from the
/// press (`at - from`, client pixels) keeps the grabbed point under the
/// pointer.
fn drag_start_origin(origin: (i32, i32), from: (i32, i32), at: (i32, i32)) -> (i32, i32) {
    (origin.0 + at.0 - from.0, origin.1 + at.1 - from.1)
}

/// Whether releasing a press that went down on `pressed` delivers a click
/// when `now` is the `windowDrag` view at the press's point on release:
/// only when the same view is still there and still drags the window.
fn delivers_click(pressed: &crate::view::NshView, now: Option<crate::view::NshView>) -> bool {
    now.is_some_and(|v| v == *pressed)
}

/// `WM_MOUSEMOVE` at `lparam` (client pixels) while window `hwnd` holds a
/// press: past the system's drag rectangle (`SM_CXDRAG` / `SM_CYDRAG` on
/// either side, as `DragDetect`'s), the system moves the window as a press
/// on its title bar would, and the app never hears of the press. True
/// when a press is held (the move is not the app's).
pub(crate) fn press_moved(surface: &Surface, hwnd: HWND, lparam: LPARAM) -> bool {
    let Some((px, py)) = surface
        .input
        .window_press
        .borrow()
        .as_ref()
        .filter(|p| p.hwnd == hwnd)
        .map(|p| p.pixels)
    else {
        return false;
    };
    let (x, y) = (
        (lparam.0 & 0xFFFF) as i16 as i32,
        ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    );
    let dpi = crate::window::dpi(hwnd);
    // SAFETY: plain queries.
    let (cx, cy) = unsafe {
        (
            GetSystemMetricsForDpi(SM_CXDRAG, dpi),
            GetSystemMetricsForDpi(SM_CYDRAG, dpi),
        )
    };
    if !past_drag_rect((px, py), (x, y), (cx, cy)) {
        return true;
    }
    let Some(press) = take_press(surface, hwnd) else {
        return true;
    };
    let movable = crate::window::shell(hwnd).is_none_or(|s| s.attrs().movable);
    // When the window is not maximized, moving it by the pointer's offset
    // from the press before `SC_MOVE` starts keeps the grabbed point under
    // the cursor (`SC_MOVE` anchors at the message's cursor position).
    // SAFETY: plain calls on this window.
    unsafe {
        let _ = ReleaseCapture();
        if movable {
            if !zoomed(hwnd) && !crate::window::is_full_screen(hwnd) {
                let mut rect = RECT::default();
                if GetWindowRect(hwnd, &mut rect).is_ok() {
                    let (left, top) =
                        drag_start_origin((rect.left, rect.top), press.pixels, (x, y));
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        left,
                        top,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            let _ = SendMessageW(
                hwnd,
                WM_SYSCOMMAND,
                Some(WPARAM((SC_MOVE | HTCAPTION) as usize)),
                Some(press.screen),
            );
        }
    }
    // The move loop has ended by now (its `WM_EXITSIZEMOVE` said so), or
    // the window cannot be moved and none ran.
    hold_ended(hwnd);
    true
}

/// `WM_LBUTTONUP` at `at` (client points) while window `hwnd` holds a
/// press: a click, which the app gets pressed where it went down, if the
/// view it went down on is still there and still drags the window (a view
/// that appeared under the pointer meanwhile gets no press it never saw).
/// True when a press was held.
pub(crate) fn press_released(surface: &Rc<Surface>, hwnd: HWND, at: (f32, f32)) -> bool {
    let Some(press) = take_press(surface, hwnd) else {
        return false;
    };
    // SAFETY: a plain call.
    let _ = unsafe { ReleaseCapture() };
    if delivers_click(
        &press.view,
        crate::input::drag_view(surface, press.at.0, press.at.1),
    ) {
        crate::window::click(surface, press.at, at);
    }
    hold_ended(hwnd);
    true
}

/// Window `hwnd` lost the mouse capture: its held press is forgotten, and
/// the hold ended.
pub(crate) fn press_cancelled(surface: &Surface, hwnd: HWND) {
    if take_press(surface, hwnd).is_some() {
        hold_ended(hwnd);
    }
}

/// Presses window `hwnd`'s close button as the user does (`nsh test`):
/// the system command its click sends, at a point on it, so that the
/// window's own close path tells the app `closeButton`. An error when the
/// window has none (no frame, a hidden title bar without one, or
/// `closable: false`).
#[cfg(feature = "dev")]
pub(crate) fn press_close_button(hwnd: HWND) -> Result<(), String> {
    use windows::Win32::Graphics::{
        Dwm::{DWMWA_CAPTION_BUTTON_BOUNDS, DwmGetWindowAttribute},
        Gdi::ClientToScreen,
    };
    let attrs = crate::window::shell(hwnd)
        .map(|s| s.attrs())
        .ok_or("not a window of the app's")?;
    if !attrs.closable {
        return Err("the window cannot be closed by the user (closable: false)".into());
    }
    if crate::window::is_full_screen(hwnd) || attrs.frameless() {
        return Err("the window has no close button (no frame, or full screen)".into());
    }
    if attrs.hidden_title_bar() && crate::shell::caption_buttons(&attrs).is_empty() {
        return Err("the window has no close button (the app draws its own)".into());
    }
    let mut p = POINT::default();
    // SAFETY: queries with local out values on a live window.
    unsafe {
        if attrs.hidden_title_bar() {
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let scale = crate::window::dpi(hwnd) as f32 / 96.0;
            p.x = client.right - (BUTTON_WIDTH * scale / 2.0) as i32;
            p.y = (caption_height(hwnd) * scale / 2.0) as i32;
            let _ = ClientToScreen(hwnd, &mut p);
        } else {
            let mut buttons = RECT::default();
            let mut window = RECT::default();
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_BUTTON_BOUNDS,
                &mut buttons as *mut RECT as *mut _,
                std::mem::size_of::<RECT>() as u32,
            )
            .map_err(|e| format!("the window's caption buttons: {e}"))?;
            GetWindowRect(hwnd, &mut window).map_err(|e| e.to_string())?;
            // The close button is the rightmost.
            let height = buttons.bottom - buttons.top;
            p.x = window.left + buttons.right - height / 2;
            p.y = window.top + buttons.top + height / 2;
        }
        let at = LPARAM(((p.y as u16 as isize) << 16) | p.x as u16 as isize);
        let code = SendMessageW(hwnd, WM_NCHITTEST, None, Some(at)).0 as u32;
        if code != HTCLOSE {
            return Err("the window has no close button".into());
        }
        PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), at)
            .map_err(|e| e.to_string())
    }
}

/// The mouse moved over window `hwnd`'s client area: off the caption
/// buttons.
pub(crate) fn client_mouse_moved(surface: &Surface, hwnd: HWND) {
    if let Some(shell) = crate::window::shell(hwnd) {
        let cleared_press = shell.pressed.replace(0) != 0;
        if shell.hover.get() != 0 {
            set_hover(surface, hwnd, 0);
        } else if cleared_press {
            invalidate_buttons(surface, hwnd);
        }
    }
}

/// `WM_NCACTIVATE`: the caption buttons dim in an inactive window. With
/// the title bar the app's, the default handling must not paint the old
/// caption over the app (`lparam` -1).
pub(crate) fn nc_activate(
    surface: &Surface,
    hwnd: HWND,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    if let Some(shell) = crate::window::shell(hwnd) {
        let inactive = wparam.0 == 0;
        shell.inactive.set(inactive);
        if inactive {
            shell.pressed.set(0);
        }
    }
    crate::window::invalidate(hwnd);
    surface.invalidate();
    if !custom_caption(hwnd) {
        // SAFETY: default handling, then the dark menu bar's line.
        let r = unsafe { DefWindowProcW(hwnd, WM_NCACTIVATE, wparam, lparam) };
        paint_menu_bar_line(surface, hwnd);
        return Some(r);
    }
    // SAFETY: default handling, told not to repaint the frame.
    Some(unsafe { DefWindowProcW(hwnd, WM_NCACTIVATE, wparam, LPARAM(-1)) })
}

/// Draws the caption buttons over the app in window `hwnd` (`width`
/// points wide), with its title bar hidden.
pub(crate) fn draw(surface: &Surface, hwnd: HWND, dc: &ID2D1DeviceContext, scale: f32, width: f32) {
    let Some(attrs) = framed_attrs(hwnd).filter(|a| a.hidden_title_bar()) else {
        return;
    };
    let Some(shell) = crate::window::shell(hwnd) else {
        return;
    };
    let dark = crate::shell::dark(surface, hwnd);
    // Lines one device pixel wide, on pixel centers.
    let px = 1.0 / scale;
    let snap = |v: f32| (v * scale).round() / scale + px / 2.0;
    let glyph = 10.0;
    let (band_top, bottom, right) = caption_band(hwnd);
    let caption = bottom - band_top;
    for (i, code) in crate::shell::caption_buttons(&attrs)
        .into_iter()
        .enumerate()
    {
        let x = width - right - BUTTON_WIDTH * (i + 1) as f32;
        // A window that cannot close shows its close button dimmed, inert.
        let enabled = code != HTCLOSE || attrs.closable;
        let hovered = enabled && shell.hover.get() == code;
        let pressed = hovered && shell.pressed.get() == code;
        let background = match (code == HTCLOSE, hovered, pressed, dark) {
            (_, false, ..) => None,
            (true, true, false, _) => Some(Color::rgba(0xc4, 0x2b, 0x1c, 0xff)),
            (true, true, true, _) => Some(Color::rgba(0xc4, 0x2b, 0x1c, 0xe6)),
            (false, true, false, false) => Some(Color::rgba(0, 0, 0, 0x12)),
            (false, true, true, false) => Some(Color::rgba(0, 0, 0, 0x1c)),
            (false, true, false, true) => Some(Color::rgba(0xff, 0xff, 0xff, 0x14)),
            (false, true, true, true) => Some(Color::rgba(0xff, 0xff, 0xff, 0x0c)),
        };
        let foreground = if code == HTCLOSE && hovered {
            Color(0xffff_ffff)
        } else {
            let alpha = if !enabled || (shell.inactive.get() && !hovered) {
                0x70
            } else {
                0xff
            };
            if dark {
                Color::rgba(0xff, 0xff, 0xff, alpha)
            } else {
                Color::rgba(0, 0, 0, alpha)
            }
        };
        // SAFETY: drawing on the context between its BeginDraw / EndDraw.
        unsafe {
            use windows::Win32::Graphics::{
                Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            };
            if let Some(bg) = background
                && let Ok(brush) = dc.CreateSolidColorBrush(&color_f(bg), None)
            {
                dc.FillRectangle(&rect_f(x, band_top, BUTTON_WIDTH, caption), &brush);
            }
            let Ok(brush) = dc.CreateSolidColorBrush(&color_f(foreground), None) else {
                continue;
            };
            // The system's own caption glyphs (Windows 11's Segoe Fluent
            // Icons, Windows 10's Segoe MDL2 Assets), as native title bars
            // draw them; lines where neither font is installed.
            if let Some(format) = icon_format() {
                let ch = match code {
                    HTMINBUTTON => '\u{E921}',
                    HTMAXBUTTON if zoomed(hwnd) => '\u{E923}',
                    HTMAXBUTTON => '\u{E922}',
                    _ => '\u{E8BB}',
                };
                let mut buf = [0u16; 2];
                let units = ch.encode_utf16(&mut buf);
                dc.DrawText(
                    units,
                    &format,
                    &rect_f(x, band_top, BUTTON_WIDTH, caption),
                    &brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
                continue;
            }
            let left = snap(x + (BUTTON_WIDTH - glyph) / 2.0);
            let top = snap(band_top + (caption - glyph) / 2.0);
            let (right, bottom) = (left + glyph - px, top + glyph - px);
            let line = |a: (f32, f32), b: (f32, f32)| {
                dc.DrawLine(
                    Vector2 { X: a.0, Y: a.1 },
                    Vector2 { X: b.0, Y: b.1 },
                    &brush,
                    px,
                    None,
                );
            };
            match code {
                HTMINBUTTON => {
                    let y = snap(caption / 2.0);
                    line((left, y), (right + px, y));
                }
                HTMAXBUTTON if zoomed(hwnd) => {
                    // Restore: a square with another behind it.
                    let o = 2.0;
                    dc.DrawRectangle(
                        &rect_f(left, top + o, glyph - o - px, glyph - o - px),
                        &brush,
                        px,
                        None,
                    );
                    line((left + o, top + o), (left + o, top));
                    line((left + o, top), (right, top));
                    line((right, top), (right, bottom - o));
                    line((right, bottom - o), (right - o, bottom - o));
                }
                HTMAXBUTTON => {
                    dc.DrawRectangle(&rect_f(left, top, glyph - px, glyph - px), &brush, px, None);
                }
                _ => {
                    line((left, top), (right + px, bottom + px));
                    line((right + px, top), (left, bottom + px));
                }
            }
        }
    }
}

thread_local! {
    /// [`icon_format`], kept from its first use (`Some(None)`: no such font).
    static ICON_FORMAT: RefCell<Option<Option<IDWriteTextFormat>>> = const { RefCell::new(None) };
}

/// Drops this UI thread's caption glyph format.
pub(crate) fn clear_thread_cache() {
    let _ = ICON_FORMAT.try_with(|format| format.borrow_mut().take());
}

#[cfg(test)]
pub(crate) fn is_cached() -> bool {
    ICON_FORMAT.with_borrow(Option::is_some)
}

/// The caption glyphs' font, the one the system's title bars use, centered
/// in a button; `None` when no such font is installed.
pub(crate) fn icon_format() -> Option<IDWriteTextFormat> {
    ICON_FORMAT.with_borrow_mut(|format| format.get_or_insert_with(make_icon_format).clone())
}

fn make_icon_format() -> Option<IDWriteTextFormat> {
    let family = icon_font()?;
    // SAFETY: COM calls with valid strings.
    unsafe {
        let format = crate::gfx::dwrite()
            .CreateTextFormat(
                &HSTRING::from(family),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                // The size Windows' caption buttons use.
                10.0,
                &HSTRING::new(),
            )
            .ok()?;
        let _ = format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        Some(format)
    }
}

/// The installed icon font with the caption glyphs, newest first.
fn icon_font() -> Option<&'static str> {
    let factory = crate::gfx::dwrite();
    let mut collection = None;
    // SAFETY: COM calls with local out values.
    unsafe {
        factory
            .GetSystemFontCollection(&mut collection, false)
            .ok()?;
        let collection = collection?;
        ["Segoe Fluent Icons", "Segoe MDL2 Assets"]
            .into_iter()
            .find(|name| {
                let (mut index, mut exists) = (0u32, windows::core::BOOL(0));
                collection
                    .FindFamilyName(&HSTRING::from(*name), &mut index, &mut exists)
                    .is_ok()
                    && exists.as_bool()
            })
    }
}

use windows::{
    Win32::Graphics::DirectWrite::{
        DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_WORD_WRAPPING_NO_WRAP, IDWriteTextFormat,
    },
    core::HSTRING,
};

// --- Menus ------------------------------------------------------------------------------

type SetPreferredAppMode = unsafe extern "system" fn(i32) -> i32;
type FlushMenuThemes = unsafe extern "system" fn();

/// Themes the process' menus dark (or light): uxtheme's undocumented
/// `SetPreferredAppMode` (ordinal 135, Windows 10 1903 and later) and
/// `FlushMenuThemes` (136).
fn theme_menus(dark: bool) {
    thread_local! {
        static FUNCTIONS: Option<(SetPreferredAppMode, FlushMenuThemes)> = {
            // SAFETY: uxtheme stays loaded; the ordinals have these
            // signatures on every Windows version that exports them.
            unsafe {
                LoadLibraryW(w!("uxtheme.dll")).ok().and_then(|module| {
                    let set = GetProcAddress(module, PCSTR(135 as *const u8))?;
                    let flush = GetProcAddress(module, PCSTR(136 as *const u8))?;
                    Some((
                        std::mem::transmute::<unsafe extern "system" fn() -> isize, SetPreferredAppMode>(set),
                        std::mem::transmute::<unsafe extern "system" fn() -> isize, FlushMenuThemes>(flush),
                    ))
                })
            }
        };
        static DARK: Cell<Option<bool>> = const { Cell::new(None) };
    }
    if DARK.with(|d| d.replace(Some(dark))) == Some(dark) {
        return;
    }
    FUNCTIONS.with(|f| {
        if let Some((set, flush)) = f {
            // SAFETY: the functions loaded above; 2 forces dark, 3 light.
            unsafe {
                set(if dark { 2 } else { 3 });
                flush();
            }
        }
    });
}

/// Escapes `&` so Win32 renders it literally instead of as a mnemonic prefix.
fn escape_menu_label(label: &str) -> String {
    label.replace('&', "&&")
}

/// A submenu's NUL-terminated UTF-16 title with `&` escaped.
fn submenu_text(label: &str) -> Vec<u16> {
    escape_menu_label(label)
        .encode_utf16()
        .chain(Some(0))
        .collect()
}

/// A menu item's text: `&` shows as itself, the shortcut after a tab; a
/// role's label from `labels` when it has none of its own.
fn item_text(action: &MenuAction, labels: &MenuLabels) -> Vec<u16> {
    let label = match action.role {
        Some(role) if action.label.is_empty() => labels.label(role),
        _ => &action.label,
    };
    let mut text = escape_menu_label(label);
    if let Some(shortcut) = &action.shortcut {
        text.push('\t');
        text.push_str(&shortcut.label());
    }
    text.encode_utf16().chain(Some(0)).collect()
}

/// The roles Windows has no counterpart for: hiding the other apps and
/// showing them again are macOS's. Their items are left out, with a warning
/// so the app knows why. `About` stays (the app hears it, and shows its own
/// panel) and `Hide` minimizes the window.
pub(crate) fn unsupported(role: Option<MenuRole>) -> bool {
    let skip = matches!(role, Some(MenuRole::HideOthers | MenuRole::ShowAll));
    // Once per role: menus are rebuilt and searched for shortcuts often.
    static WARNED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    let bit = if role == Some(MenuRole::ShowAll) {
        2
    } else {
        1
    };
    if skip && WARNED.fetch_or(bit, std::sync::atomic::Ordering::Relaxed) & bit == 0 {
        log::warn!("nsh: menu role {role:?} has no Windows equivalent; the item is left out");
    }
    skip
}

/// How long a context menu waits for its icons before it opens without the
/// ones still loading: short enough not to feel like waiting, long enough
/// for a bundled file.
const ICON_WAIT: Duration = Duration::from_millis(100);

/// The bitmaps of a menu's icons: they must outlive the menu, which does
/// not own them.
#[derive(Default)]
struct IconBitmaps(Vec<HBITMAP>);

impl Drop for IconBitmaps {
    fn drop(&mut self) {
        for bitmap in self.0.drain(..) {
            // SAFETY: a bitmap made here that no menu shows any more: the
            // owner drops these after the menu (`MenuIcons`).
            let _ = unsafe { DeleteObject(bitmap.into()) };
        }
    }
}

/// What a menu's icons need while it exists: replaced or dropped once
/// the menu is destroyed or no longer shown, which gives up the loads and
/// frees the bitmaps.
#[derive(Default)]
struct MenuIcons {
    loads: Vec<crate::image::Load>,
    /// Held for the menu, dropped after `loads`.
    _bitmaps: Rc<RefCell<IconBitmaps>>,
}

/// An item whose icon is to load.
struct PendingIcon {
    menu: HMENU,
    /// The item's position in `menu`.
    position: u32,
    source: ImageSource,
    enabled: bool,
}

/// The side of a menu icon in pixels at the DPI of `hwnd` (the small icon's,
/// as Windows' own menus draw) and the pixels per point of that side.
fn icon_size(hwnd: HWND) -> (u32, f32) {
    // SAFETY: a plain query.
    let side = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, crate::window::dpi(hwnd)) };
    let side = side.max(1) as u32;
    (side, side as f32 / menu_icon::SIDE.0)
}

/// The color of an SVG icon: the text of a menu in the theme [`theme_menus`]
/// sets, as Win32 draws no template. A hot item keeps its text's color in
/// both themes.
fn icon_color(dark: bool, enabled: bool) -> Color {
    // `COLORREF`s: 0x00BBGGRR.
    let color = match (dark, enabled) {
        (true, true) => BAR_TEXT,
        (true, false) => BAR_TEXT_DISABLED,
        // SAFETY: plain queries.
        (false, true) => unsafe { GetSysColor(COLOR_MENUTEXT) },
        // SAFETY: as above.
        (false, false) => unsafe { GetSysColor(COLOR_GRAYTEXT) },
    };
    let [r, g, b, _] = color.to_le_bytes();
    Color::rgba(r, g, b, 255)
}

/// A 32-bit premultiplied ARGB bitmap of `icon`, `side` × `side`. A disabled
/// item's is dimmed here: nothing documents Windows doing that for an alpha
/// bitmap.
fn icon_bitmap(
    icon: &crate::image::MenuIcon,
    side: u32,
    dark: bool,
    enabled: bool,
) -> Option<HBITMAP> {
    let (width, height) = icon.frame.size();
    let mut pixels = menu_icon::canvas(icon.frame.data(), width, height, side);
    if icon.template {
        menu_icon::tint(&mut pixels, icon_color(dark, enabled));
    } else if !enabled {
        menu_icon::fade(&mut pixels, 0.4);
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side as i32,
            // Bottom-up, the layout Windows' sample for menu bitmaps uses.
            biHeight: side as i32,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    // SAFETY: the header describes a DIB section of `side` rows of `side`
    // 32-bit pixels, which it allocates; `bits` is written before it is
    // read, and the rows copied are that long.
    unsafe {
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(bitmap.into());
            return None;
        }
        let stride = side as usize * 4;
        let out = std::slice::from_raw_parts_mut(bits.cast::<u8>(), stride * side as usize);
        for (to, from) in out
            .chunks_exact_mut(stride)
            .zip(pixels.chunks_exact(stride).rev())
        {
            to.copy_from_slice(from);
        }
        Some(bitmap)
    }
}

/// Loads the icons of `pending` at window `hwnd`'s DPI, setting each on its
/// item as it arrives (at once when in memory, as [`show_popup`]'s are) and
/// keeping its bitmap in `bitmaps`. A load never outlives its menu: its
/// owner gives it up first.
fn load_icons(
    surface: &Surface,
    hwnd: HWND,
    pending: Vec<PendingIcon>,
    bitmaps: &Rc<RefCell<IconBitmaps>>,
) -> Vec<crate::image::Load> {
    let (side, scale) = icon_size(hwnd);
    let dark = crate::system::dark(surface);
    pending
        .into_iter()
        .filter_map(|item| {
            let uri = item.source.uri.clone();
            let bitmaps = bitmaps.clone();
            crate::image::load_menu_icon(surface, &item.source, scale, move |loaded| {
                let icon = match loaded {
                    Ok(icon) => icon,
                    Err(e) => {
                        log::warn!("menu icon {uri}: {e}");
                        return;
                    }
                };
                let Some(bitmap) = icon_bitmap(&icon, side, dark, item.enabled) else {
                    log::warn!("menu icon {uri}: cannot make a bitmap");
                    return;
                };
                bitmaps.borrow_mut().0.push(bitmap);
                let info = MENUITEMINFOW {
                    cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                    fMask: MIIM_BITMAP,
                    hbmpItem: bitmap,
                    ..Default::default()
                };
                // SAFETY: a menu of this thread that exists while the load
                // does ([`MenuIcons`]); `bitmaps` keeps the bitmap as long.
                unsafe {
                    let _ = SetMenuItemInfoW(item.menu, item.position, true, &info);
                }
            })
        })
        .collect()
}

/// Appends `items` to `menu`, numbering their commands in `entries`
/// (command id = index + 1) and adding the items with an icon to `icons`,
/// but for this level's without `with_icons` (a menu bar's titles are text);
/// roles with no label of their own read `labels`.
fn append(
    menu: HMENU,
    items: &[MenuItem],
    labels: &MenuLabels,
    entries: &mut Vec<Entry>,
    icons: &mut Vec<PendingIcon>,
    with_icons: bool,
) {
    // The position of the item just appended.
    // SAFETY: a plain query on a live menu.
    let last = || unsafe { GetMenuItemCount(Some(menu)) }.max(1) as u32 - 1;
    let mut last_separator = true;
    for item in items {
        // SAFETY: appending to a live menu with NUL-terminated strings; a
        // submenu belongs to its parent once appended.
        unsafe {
            match item {
                MenuItem::Separator => {
                    if !last_separator {
                        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                        last_separator = true;
                    }
                }
                MenuItem::Action(action) => {
                    if unsupported(action.role) {
                        continue;
                    }
                    entries.push(Entry {
                        id: action.id,
                        role: action.role,
                    });
                    let mut flags = MF_STRING;
                    if !action.enabled {
                        flags |= MF_GRAYED;
                    }
                    if action.checked == Some(true) {
                        flags |= MF_CHECKED;
                    }
                    let text = item_text(action, labels);
                    let _ = AppendMenuW(menu, flags, entries.len(), PCWSTR(text.as_ptr()));
                    if let Some(source) = action.icon.clone().filter(|_| with_icons) {
                        icons.push(PendingIcon {
                            menu,
                            position: last(),
                            source,
                            enabled: action.enabled,
                        });
                    }
                    last_separator = false;
                }
                MenuItem::Submenu {
                    label,
                    enabled,
                    items,
                    icon,
                    ..
                } => {
                    let Ok(sub) = CreatePopupMenu() else { continue };
                    append(sub, items, labels, entries, icons, true);
                    let mut flags = MF_POPUP | MF_STRING;
                    if !enabled {
                        flags |= MF_GRAYED;
                    }
                    let text = submenu_text(label);
                    let _ = AppendMenuW(menu, flags, sub.0 as usize, PCWSTR(text.as_ptr()));
                    if let Some(source) = icon.clone().filter(|_| with_icons) {
                        icons.push(PendingIcon {
                            menu,
                            position: last(),
                            source,
                            enabled: *enabled,
                        });
                    }
                    last_separator = false;
                }
            }
        }
    }
}

/// Whether window `hwnd` shows the application menu as its menu bar: the
/// surface's own top-level window and the app's normal windows (not its
/// dialogs, panels, popups or overlays), unless the title bar is the app's
/// or the window is in full screen.
fn shows_bar(surface: &Surface, hwnd: HWND) -> bool {
    let eligible = if hwnd == surface.hwnd() {
        top_level(hwnd)
    } else {
        crate::window::app_window_root(hwnd).is_some()
            && crate::window::shell(hwnd).is_some_and(|s| s.kind.get() == WindowKind::Normal)
    };
    eligible && !custom_caption(hwnd) && !crate::window::is_full_screen(hwnd)
}

/// Shows the application menu as the menu bar of every window that shows
/// it ([`shows_bar`]).
fn show_menu_bar(surface: &Surface) {
    let mut windows = crate::app_window::hwnds(surface);
    let host = surface.hwnd();
    if !host.is_invalid() {
        windows.insert(0, host);
    }
    for hwnd in windows {
        update_bar(surface, hwnd);
    }
}

/// Makes the application menu shown from the app's: completed with the
/// standard Edit menu and Exit item in the current labels.
fn complete_menu(surface: &Surface) {
    let c = &surface.chrome;
    let shown = c.app_menu.borrow().as_ref().map(|items| {
        let mut bar = nsh_core::desktop::menu_bar(items, false);
        c.labels.borrow().title_menus(&mut bar);
        bar.into()
    });
    *c.menu.borrow_mut() = shown;
}

/// Gives window `hwnd` the application menu as its menu bar, made anew, or
/// takes its bar away when it shows none ([`shows_bar`]).
fn update_bar(surface: &Surface, hwnd: HWND) {
    let c = &surface.chrome;
    let shown = c.menu.borrow().clone().filter(|_| shows_bar(surface, hwnd));
    // Taken out before the window hears of the change: the messages that
    // `SetMenu` and `DrawMenuBar` send read the bars.
    let mut old = take_bar(surface, hwnd);
    if old.is_none() && shown.is_none() {
        return;
    }
    // The old bar's loads end now: they set items of a menu about to go.
    if let Some(old) = &mut old {
        old.icons.loads.clear();
    }
    // Windows keeps the outer size of a window whose bar comes or goes: a
    // window of the app's own that does not show yet keeps the content size
    // it opens with instead.
    // SAFETY: a plain query.
    let keep = (crate::window::app_window_root(hwnd).is_some()
        && !unsafe { IsWindowVisible(hwnd) }.as_bool())
    .then(|| client_rect(hwnd));
    let mut entries = Vec::new();
    let mut icons = Vec::new();
    // SAFETY: menus made, set and destroyed on this thread; the old bar is
    // destroyed once the window no longer shows it, then its bitmaps freed.
    let bar = unsafe {
        let bar = match &shown {
            Some(items) => CreateMenu().ok().inspect(|bar| {
                let labels = c.labels.borrow();
                append(*bar, items, &labels, &mut entries, &mut icons, false);
            }),
            None => None,
        };
        theme_menus(crate::system::dark(surface));
        let _ = SetMenu(hwnd, bar);
        if let Some(old) = &old {
            let _ = DestroyMenu(old.menu);
        }
        let _ = DrawMenuBar(hwnd);
        bar
    };
    drop(old);
    if let Some(menu) = bar {
        let bitmaps = Rc::default();
        let loads = load_icons(surface, hwnd, icons, &bitmaps);
        c.bars.borrow_mut().push(Bar {
            hwnd,
            menu,
            entries,
            icons: MenuIcons {
                loads,
                _bitmaps: bitmaps,
            },
        });
    }
    if let Some(rect) = keep {
        let now = client_rect(hwnd);
        if now.bottom - now.top != rect.bottom - rect.top {
            crate::window::fit_content(hwnd, (rect.right - rect.left, rect.bottom - rect.top));
        }
    }
}

/// Takes window `hwnd`'s bar out of the surface's.
fn take_bar(surface: &Surface, hwnd: HWND) -> Option<Bar> {
    let mut bars = surface.chrome.bars.borrow_mut();
    let i = bars.iter().position(|b| b.hwnd == hwnd)?;
    Some(bars.remove(i))
}

/// Window `hwnd` is being destroyed (`WM_DESTROY`): its menu bar goes
/// with it, destroyed here, not by the system, so that no bar is left
/// naming a menu that is gone.
pub(crate) fn window_destroyed(surface: &Surface, hwnd: HWND) {
    if surface.chrome.nc_rbutton.get() == Some(hwnd) {
        surface.chrome.nc_rbutton.set(None);
    }
    let Some(mut bar) = take_bar(surface, hwnd) else {
        return;
    };
    bar.icons.loads.clear();
    // SAFETY: the window, still alive while it handles `WM_DESTROY`, lets go
    // of the menu, which this thread made.
    unsafe {
        let _ = SetMenu(hwnd, None);
        let _ = DestroyMenu(bar.menu);
    }
}

/// `WM_COMMAND` from the menu bar of window `hwnd`: its role acts on that
/// window.
pub(crate) fn menu_command(surface: &Rc<Surface>, hwnd: HWND, command: u16) {
    let entry = surface
        .chrome
        .bars
        .borrow()
        .iter()
        .find(|b| b.hwnd == hwnd)
        .and_then(|b| b.entries.get((command as usize).wrapping_sub(1)).copied());
    if let Some(entry) = entry {
        choose(surface, hwnd, entry.id, entry.role, None);
    }
}

/// An item was chosen in window `hwnd` (its menu bar, a context menu it
/// showed, a shortcut pressed in it): the platform carries out its role on
/// that window, the app hears about the rest.
fn choose(
    surface: &Rc<Surface>,
    hwnd: HWND,
    id: u32,
    role: Option<MenuRole>,
    area: Option<&NshView>,
) {
    let host = surface.hwnd();
    match role {
        // An embedding app's window is its own to close or keep.
        Some(MenuRole::Quit) if top_level(host) => {
            // The app hears it and decides while it listens.
            if !crate::quit_request::ask(surface, false) {
                quit(surface);
            }
        }
        Some(MenuRole::Quit) => close_by_menu(host),
        Some(MenuRole::Close) => close_by_menu(hwnd),
        Some(MenuRole::Minimize | MenuRole::Hide) => {
            // SAFETY: a plain call.
            let _ = unsafe { ShowWindow(hwnd, SW_MINIMIZE) };
        }
        Some(MenuRole::Zoom) => toggle_maximize(hwnd),
        // A window that cannot go full screen (a dialog) stays as it is.
        Some(MenuRole::ToggleFullScreen) => {
            if crate::app_window::full_screen_eligible(hwnd) {
                crate::window::toggle_full_screen(hwnd);
            }
        }
        // The area the app's menu is for, as its own menu would.
        Some(role)
            if area.is_some_and(|area| crate::selectable_view::menu_role(surface, area, role)) => {}
        Some(role) if role.edits_text() => {
            // The focused field's own keys, in the window's own tree.
            let _root = crate::window::app_window_root(hwnd)
                .and_then(|id| crate::app_window::enter(surface, id));
            let (vk, shift) = match role {
                MenuRole::Undo => (0x5A, false),
                MenuRole::Redo => (0x59, false),
                MenuRole::Cut => (0x58, false),
                MenuRole::Copy => (0x43, false),
                MenuRole::Paste => (0x56, false),
                _ => (0x41, false),
            };
            crate::input::key(
                surface,
                KeyEvent {
                    vk,
                    down: true,
                    repeat: false,
                    modifiers: Modifiers {
                        ctrl: true,
                        shift,
                        ..Default::default()
                    },
                    scan: 0,
                    extended: false,
                    sys: false,
                    translated: false,
                    time: None,
                },
            );
        }
        _ => {}
    }
    if id != 0 {
        surface.event(
            ROOT_ID,
            EventKind::Menu,
            EventPayload::Map(vec![("id", PayloadValue::Number(id as f64))]),
        );
    }
}

/// Closes window `hwnd` as the window menu's Close does: the app hears a
/// close press.
fn close_by_menu(hwnd: HWND) {
    if let Some(shell) = crate::window::shell(hwnd) {
        shell.close_command.set(Some(crate::shell::SysClose::Menu));
    }
    // SAFETY: posting to a window by handle; a window gone ignores it.
    let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
}

/// Resolves a popup anchor into physical screen coordinates for `TrackPopupMenuEx`.
fn popup_screen_point(surface: &Surface, hwnd: HWND, at: PopupAnchor) -> POINT {
    match at {
        PopupAnchor::Screen(p) => p,
        PopupAnchor::Client(x, y) => {
            let scale = scale_of(surface, hwnd);
            let mut p = POINT {
                x: (x * scale).round() as i32,
                y: (y * scale).round() as i32,
            };
            // SAFETY: a plain call with a local point.
            let _ = unsafe { windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut p) };
            p
        }
        PopupAnchor::Cursor => {
            let mut p = POINT::default();
            // SAFETY: a local out value.
            let _ = unsafe { GetCursorPos(&mut p) };
            p
        }
    }
}

/// `WM_NSH_MENU`: shows the context menu asked for.
pub(crate) fn show_popup(surface: &Rc<Surface>, hwnd: HWND) {
    // Ignore stale `WM_NSH_MENU` wakeups (such as an `ICON_WAIT` timer firing
    // after the popup was already taken) before touching any active menu.
    let pending_awaited = match surface.chrome.popup.borrow().as_ref() {
        Some(pending) => pending.awaited,
        None => return,
    };
    // Avoid recursive re-entrancy while a custom popup menu is already open:
    // cancel the active menu and re-post `WM_NSH_MENU` so the new menu opens
    // after the old one finishes cleanup. When replacing an `awaited` app menu
    // with a newer `awaited` menu, `nsh-core` already settled the old promise
    // and registered the new one in `m.closed`, so suppress the stale close.
    if crate::popup_menu::is_active() {
        if surface.chrome.tracking_app_popup.get() && pending_awaited {
            surface.chrome.app_popup_ended.set(true);
        }
        crate::popup_menu::cancel();
        post_popup(hwnd);
        return;
    }
    let Some(Popup {
        items,
        at,
        end,
        actions,
        area,
        awaited,
        edit_menu,
        tray,
    }) = surface.chrome.popup.borrow_mut().take()
    else {
        return;
    };
    let mut entries = Vec::new();
    let mut deferred_msg: Option<crate::popup_menu::DeferredMsg> = None;
    let mut use_native = tray || crate::popup_menu::should_use_native(surface);
    let mut chosen = 0usize;

    if !use_native {
        let p = popup_screen_point(surface, hwnd, at);
        let (icon_side, icon_scale) = popup_icon_size(p, hwnd);
        let dark = crate::system::dark(surface);
        let font_scale = surface.font_scale();

        let mut custom_entries = Vec::new();
        let mut pending_icon = false;
        // Prepare rows and release the `labels` `RefCell` borrow BEFORE
        // entering the modal loop so `SetMenuLabels` on `WM_NSH_WAKE` never
        // collides with an active borrow.
        let prepared = {
            let labels = surface.chrome.labels.borrow();
            let mut resolve_icon = |source: &nsh_core::ImageSource,
                                    enabled: bool,
                                    destructive: bool| {
                let loaded: Rc<RefCell<Option<crate::image::MenuIcon>>> = Rc::default();
                let slot = loaded.clone();
                let load = crate::image::load_menu_icon(surface, source, icon_scale, move |res| {
                    if let Ok(icon) = res {
                        *slot.borrow_mut() = Some(icon);
                    }
                });
                match loaded.borrow_mut().take() {
                    Some(icon) => Some(crate::popup_menu::rasterize_icon(
                        &icon,
                        icon_side,
                        dark,
                        enabled,
                        destructive,
                    )),
                    None => {
                        if load.is_some() {
                            pending_icon = true;
                        }
                        None
                    }
                }
            };
            crate::popup_menu::prepare(&items, &labels, &mut custom_entries, &mut resolve_icon)
        };
        if pending_icon {
            // At least one icon is still decoding past `ICON_WAIT`; fall back
            // to the native `TrackPopupMenuEx` path so `load_icons` keeps `Load`
            // handles alive and populates slow icons as they arrive.
            use_native = true;
        } else {
            surface.chrome.popup_icons.borrow_mut().clear();
        }

        if !use_native && !prepared.is_empty() {
            // Bring the owning top-level window to the foreground (unless running
            // in background test mode) so clicking another app dismisses the menu.
            if !crate::window::in_background() {
                // SAFETY: plain window hierarchy and foreground activation calls.
                unsafe {
                    let root = GetAncestor(hwnd, GA_ROOT);
                    let target = if !root.is_invalid() { root } else { hwnd };
                    let _ = SetForegroundWindow(target);
                }
            }
            #[cfg(feature = "dev")]
            if actions.is_empty() || edit_menu {
                *surface.chrome.tracked_popup.borrow_mut() = Some(items.clone());
            }
            surface.chrome.tracking_app_popup.set(awaited);
            surface.chrome.tracking_edit_menu.set(edit_menu);
            let outcome = crate::popup_menu::track(hwnd, prepared, p, end, dark, font_scale);
            surface.chrome.tracking_app_popup.set(false);
            surface.chrome.tracking_edit_menu.set(false);
            match outcome {
                crate::popup_menu::TrackResult::Chosen(c) => {
                    entries.extend(custom_entries.into_iter().map(|e| Entry {
                        id: e.id,
                        role: e.role,
                    }));
                    chosen = c;
                }
                crate::popup_menu::TrackResult::Dismissed {
                    deferred_msg: deferred,
                } => {
                    entries.extend(custom_entries.into_iter().map(|e| Entry {
                        id: e.id,
                        role: e.role,
                    }));
                    deferred_msg = deferred;
                }
                crate::popup_menu::TrackResult::FallbackToNative {
                    deferred_msg: deferred,
                } => {
                    if let Some(deferred) = deferred {
                        deliver_deferred_msg(deferred);
                    }
                    use_native = true;
                }
            }
        }
    }

    if use_native {
        let mut icons = Vec::new();
        let bitmaps: Rc<RefCell<IconBitmaps>> = Rc::default();
        // SAFETY: a menu made, tracked and destroyed on this thread.
        chosen = unsafe {
            if let Ok(menu) = CreatePopupMenu() {
                {
                    let labels = surface.chrome.labels.borrow();
                    append(menu, &items, &labels, &mut entries, &mut icons, true);
                }
                // What loaded in time is in memory, on the items now; what did not
                // goes on them while the menu is open.
                let loads = load_icons(surface, hwnd, icons, &bitmaps);
                surface.chrome.popup_icons.borrow_mut().clear();
                let p = popup_screen_point(surface, hwnd, at);
                theme_menus(crate::system::dark(surface));
                // The window must be in front for the menu to close when clicking
                // elsewhere; a background app's stays behind (the test agent closes
                // its menus itself).
                if !crate::window::in_background() {
                    let _ = SetForegroundWindow(hwnd);
                }
                #[cfg(feature = "dev")]
                if actions.is_empty() || edit_menu {
                    *surface.chrome.tracked_popup.borrow_mut() = Some(items.clone());
                }
                surface.chrome.tracking_app_popup.set(awaited);
                surface.chrome.tracking_edit_menu.set(edit_menu);
                // One tray menu at a time: one asked for while another is open
                // does not show, and leaves the open one's state alone.
                let tracks_tray = tray && surface.chrome.tray_menu.borrow().is_none();
                if tracks_tray {
                    *surface.chrome.tray_menu.borrow_mut() = Some(TrayMenu {
                        menu,
                        shape: menu_shape(&items),
                        entries: std::mem::take(&mut entries),
                    });
                }
                let chosen = TrackPopupMenuEx(
                    menu,
                    (TPM_RETURNCMD
                        | TPM_RIGHTBUTTON
                        | if end { TPM_RIGHTALIGN } else { TPM_LEFTALIGN }
                        | TPM_TOPALIGN)
                        .0,
                    p.x,
                    p.y,
                    hwnd,
                    None,
                );
                surface.chrome.tracking_app_popup.set(false);
                surface.chrome.tracking_edit_menu.set(false);
                if tracks_tray && let Some(open) = surface.chrome.tray_menu.borrow_mut().take() {
                    entries = open.entries;
                }
                drop(loads);
                let _ = DestroyMenu(menu);
                chosen.0 as usize
            } else {
                surface.chrome.popup_icons.borrow_mut().clear();
                0
            }
        };
        drop(bitmaps);
    }
    #[cfg(feature = "dev")]
    {
        surface.chrome.tracked_popup.borrow_mut().take();
        if let Some((id, role)) = surface.chrome.test_choice.take() {
            match actions.get((id as usize).wrapping_sub(1)) {
                Some(action) => action(surface),
                None => choose(surface, hwnd, id, role, area.as_ref()),
            }
        }
    }
    if let Some(entry) = entries.get(chosen.wrapping_sub(1)).copied() {
        match actions.get((entry.id as usize).wrapping_sub(1)) {
            Some(action) => action(surface),
            None => choose(surface, hwnd, entry.id, entry.role, area.as_ref()),
        }
    }
    // The app's `Menu.popup` promise settles, unless the core closed it.
    if awaited && !surface.chrome.app_popup_ended.replace(false) {
        surface.event(
            ROOT_ID,
            EventKind::Menu,
            EventPayload::Map(vec![
                ("id", PayloadValue::Number(0.0)),
                ("closed", PayloadValue::Bool(true)),
            ]),
        );
    }
    if let Some(deferred) = deferred_msg {
        deliver_deferred_msg(deferred);
    }
}

/// The shortcut key of virtual key `vk`, if it can be one.
pub(crate) fn shortcut_key(vk: u16) -> Option<Key> {
    let k = VIRTUAL_KEY(vk);
    Some(match vk {
        0x30..=0x39 | 0x41..=0x5A => Key::Char((vk as u8 as char).to_ascii_lowercase()),
        _ if (VK_F1.0..=VK_F24.0).contains(&vk) => Key::F((vk - VK_F1.0 + 1) as u8),
        // VK_SNAPSHOT.
        0x2C => Key::PrintScreen,
        _ => match k {
            VK_RETURN => Key::Enter,
            VK_ESCAPE => Key::Escape,
            VK_TAB => Key::Tab,
            VK_BACK => Key::Backspace,
            VK_DELETE => Key::Delete,
            VK_INSERT => Key::Insert,
            VK_SPACE => Key::Space,
            VK_UP => Key::Up,
            VK_DOWN => Key::Down,
            VK_LEFT => Key::Left,
            VK_RIGHT => Key::Right,
            VK_HOME => Key::Home,
            VK_END => Key::End,
            VK_PRIOR => Key::PageUp,
            VK_NEXT => Key::PageDown,
            VK_OEM_PLUS => Key::Char('='),
            VK_OEM_MINUS => Key::Char('-'),
            VK_OEM_COMMA => Key::Char(','),
            VK_OEM_PERIOD => Key::Char('.'),
            VK_OEM_1 => Key::Char(';'),
            VK_OEM_2 => Key::Char('/'),
            VK_OEM_3 => Key::Char('`'),
            VK_OEM_4 => Key::Char('['),
            VK_OEM_5 => Key::Char('\\'),
            VK_OEM_6 => Key::Char(']'),
            VK_OEM_7 => Key::Char('\''),
            _ => return None,
        },
    })
}

/// The shortcut key of virtual key `vk` for matching incoming key-down events,
/// including numpad digits and operators (kept separate from [`shortcut_key`]
/// so `global_shortcut` continues to reverse-map keys to primary-keyboard VKs).
fn matched_shortcut_key(vk: u16) -> Option<Key> {
    shortcut_key(vk).or_else(|| {
        Some(match VIRTUAL_KEY(vk) {
            // `plus` is represented as `Key::Char('=')` in `Shortcut`.
            VK_ADD => Key::Char('='),
            VK_SUBTRACT => Key::Char('-'),
            VK_DECIMAL => Key::Char('.'),
            VK_DIVIDE => Key::Char('/'),
            _ if (VK_NUMPAD0.0..=VK_NUMPAD9.0).contains(&vk) => {
                Key::Char((b'0' + (vk - VK_NUMPAD0.0) as u8) as char)
            }
            _ => return None,
        })
    })
}

/// A key pressed: the application menu's item with that shortcut is
/// chosen (true), before the app gets the key; its role acts on the window
/// the key was pressed in. Full screen's, in a window that cannot go full
/// screen, chooses nothing: the key goes on to the app.
pub(crate) fn shortcut(surface: &Rc<Surface>, event: &KeyEvent) -> bool {
    if crate::keyboard::alt_graph(event) {
        return false;
    }
    let Some(key) = matched_shortcut_key(event.vk) else {
        return false;
    };
    let window = surface.input_root().id();
    crate::text_input::flush_focused_in(surface, window);
    if crate::text_input::composing_focused_in(surface, window) {
        return false;
    }
    let m = event.modifiers;
    let pressed = Shortcut {
        key,
        ctrl: m.ctrl,
        alt: m.alt,
        shift: m.shift,
        meta: m.meta,
    };
    let editing = crate::keymap::is_editing(surface, window);
    let found = {
        let menu = surface.chrome.menu.borrow();
        let Some(items) = menu.as_deref() else {
            return false;
        };
        // `plus` is the `=` key, which `matched_shortcut_key` reads.
        MenuItem::find_shortcut(items, &pressed)
            .filter(|a| !unsupported(a.role) && (!editing || a.fires_while_editing()))
            .map(|a| (a.id, a.role))
    };
    match found {
        Some((id, role)) => {
            let hwnd = crate::app_window::hwnd_showing(surface, &surface.input_root());
            if role == Some(MenuRole::ToggleFullScreen)
                && !crate::app_window::full_screen_eligible(hwnd)
            {
                return false;
            }
            choose(surface, hwnd, id, role, None);
            if event.translated {
                crate::keymap::drop_char(surface, window);
            }
            true
        }
        None => false,
    }
}

// --- The dark menu bar ------------------------------------------------------------------

fn colorref(c: u32) -> COLORREF {
    COLORREF(c)
}

/// The menu bar's background and text in the dark theme (BGR).
const BAR_DARK: u32 = 0x002b_2b2b;
const BAR_HOT: u32 = 0x0041_4141;
const BAR_TEXT: u32 = 0x00ff_ffff;
const BAR_TEXT_DISABLED: u32 = 0x0080_8080;

/// Whether window `hwnd` shows a menu bar.
fn has_menu_bar(hwnd: HWND) -> bool {
    // SAFETY: a plain query.
    !unsafe { GetMenu(hwnd) }.is_invalid()
}

/// The menu bar's rectangle in the window's coordinates.
fn menu_bar_rect(hwnd: HWND) -> Option<RECT> {
    let mut info = MENUBARINFO {
        cbSize: std::mem::size_of::<MENUBARINFO>() as u32,
        ..Default::default()
    };
    let mut window = RECT::default();
    // SAFETY: plain queries with local out values.
    unsafe {
        GetMenuBarInfo(hwnd, OBJID_MENU, 0, &mut info).ok()?;
        GetWindowRect(hwnd, &mut window).ok()?;
    }
    let mut r = info.rcBar;
    r.left -= window.left;
    r.right -= window.left;
    r.top -= window.top;
    r.bottom -= window.top;
    Some(r)
}

/// The menu bar's messages in the dark theme (`WM_UAHDRAWMENU`,
/// `WM_UAHDRAWMENUITEM`); `None` in the light theme, whose bar is the
/// system's.
pub(crate) fn draw_menu_bar(
    surface: &Surface,
    hwnd: HWND,
    msg: u32,
    lparam: LPARAM,
) -> Option<LRESULT> {
    if !crate::system::dark(surface) || !has_menu_bar(hwnd) {
        return None;
    }
    match msg {
        WM_UAHDRAWMENU => {
            // SAFETY: the message's documented-by-use structure, valid for
            // the message; GDI calls on its device context.
            unsafe {
                let menu = &*(lparam.0 as *const UahMenu);
                let mut r = menu_bar_rect(hwnd)?;
                // The bar's own rectangle stops short of the window's right
                // border.
                r.right += 4;
                let brush = CreateSolidBrush(colorref(BAR_DARK));
                FillRect(menu.hdc, &r, brush);
                let _ = DeleteObject(brush.into());
            }
            Some(LRESULT(1))
        }
        WM_UAHDRAWMENUITEM => {
            // SAFETY: as above.
            unsafe {
                let item = &*(lparam.0 as *const UahDrawMenuItem);
                let mut text = [0u16; 256];
                let mut info = MENUITEMINFOW {
                    cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                    fMask: MIIM_STRING,
                    dwTypeData: windows::core::PWSTR(text.as_mut_ptr()),
                    cch: text.len() as u32 - 1,
                    ..Default::default()
                };
                let _ = GetMenuItemInfoW(item.um.hmenu, item.position as u32, true, &mut info);
                let state = item.dis.itemState;
                let hot = state.0 & (ODS_HOTLIGHT.0 | ODS_SELECTED.0) != 0;
                let disabled = state.0 & (ODS_GRAYED.0 | ODS_DISABLED.0 | ODS_INACTIVE.0) != 0;
                let brush = CreateSolidBrush(colorref(if hot { BAR_HOT } else { BAR_DARK }));
                FillRect(item.um.hdc, &item.dis.rcItem, brush);
                let _ = DeleteObject(brush.into());
                SetBkMode(item.um.hdc, TRANSPARENT);
                SetTextColor(
                    item.um.hdc,
                    colorref(if disabled {
                        BAR_TEXT_DISABLED
                    } else {
                        BAR_TEXT
                    }),
                );
                let mut flags = DT_CENTER | DT_SINGLELINE | DT_VCENTER;
                if state.0 & ODS_NOACCEL.0 != 0 {
                    flags |= DT_HIDEPREFIX;
                }
                let len = text.iter().position(|&u| u == 0).unwrap_or(0);
                let mut r = item.dis.rcItem;
                DrawTextW(item.um.hdc, &mut text[..len], &mut r, flags);
            }
            Some(LRESULT(1))
        }
        _ => None,
    }
}

/// Paints over the light line the system draws under the menu bar (after
/// `WM_NCPAINT` and `WM_NCACTIVATE`), in the dark theme.
pub(crate) fn paint_menu_bar_line(surface: &Surface, hwnd: HWND) {
    if !crate::system::dark(surface) || !has_menu_bar(hwnd) {
        return;
    }
    let Some(bar) = menu_bar_rect(hwnd) else {
        return;
    };
    let mut client = RECT::default();
    // SAFETY: plain GDI calls on the window's own DC, released below.
    unsafe {
        let _ = GetClientRect(hwnd, &mut client);
        let line = RECT {
            left: bar.left,
            top: bar.bottom,
            right: bar.left + client.right,
            bottom: bar.bottom + 1,
        };
        let dc = GetWindowDC(Some(hwnd));
        let brush = CreateSolidBrush(colorref(BAR_DARK));
        FillRect(dc, &line, brush);
        let _ = DeleteObject(brush.into());
        ReleaseDC(Some(hwnd), dc);
    }
}

/// Whether the application menu has icons: they are drawn for one DPI and
/// theme, and the bars showing them are made again when those change.
fn menu_has_icons(surface: &Surface) -> bool {
    surface.chrome.menu.borrow().as_ref().is_some_and(|menu| {
        let mut any = false;
        MenuItem::each_icon(menu, &mut |_| any = true);
        any
    })
}

/// The windows showing a menu bar.
pub(crate) fn bar_windows(surface: &Surface) -> Vec<HWND> {
    surface
        .chrome
        .bars
        .borrow()
        .iter()
        .map(|b| b.hwnd)
        .collect()
}

/// Window `hwnd` moved to a screen of another DPI: its bar's icons follow.
pub(crate) fn dpi_changed(surface: &Surface, hwnd: HWND) {
    if menu_has_icons(surface) && bar_windows(surface).contains(&hwnd) {
        update_bar(surface, hwnd);
    }
}

/// The appearance changed: menus and the bars follow it.
pub(crate) fn appearance_changed(surface: &Surface) {
    theme_menus(crate::system::dark(surface));
    let icons = menu_has_icons(surface);
    for hwnd in bar_windows(surface) {
        if icons {
            update_bar(surface, hwnd);
        } else {
            // SAFETY: a plain call on a window showing a bar.
            let _ = unsafe { DrawMenuBar(hwnd) };
        }
    }
    surface.invalidate();
}

#[cfg(test)]
mod tests {
    use nsh_core::{
        AttributedText, Bounds, NodeId, Points, TextLayout, ViewKind, platform::Environment,
    };

    use super::*;

    #[test]
    fn only_auto_hide_edges_reached_by_the_client_are_inset() {
        use windows::Win32::UI::Shell::ABE_BOTTOM;

        let monitor = RECT {
            left: -1920,
            top: 40,
            right: 0,
            bottom: 1120,
        };
        let mut rect = monitor;
        inset_edges(&mut rect, monitor, |edge| edge == ABE_BOTTOM);
        assert_eq!(
            rect,
            RECT {
                bottom: 1119,
                ..monitor
            }
        );

        let mut work = RECT {
            bottom: 1080,
            ..monitor
        };
        inset_edges(&mut work, monitor, |_| true);
        assert_eq!(
            work,
            RECT {
                left: -1919,
                top: 41,
                right: -1,
                bottom: 1080
            }
        );

        let mut ordinary = monitor;
        inset_edges(&mut ordinary, monitor, |_| false);
        assert_eq!(ordinary, monitor);
    }

    #[test]
    fn caption_buttons_area_is_the_right_of_the_title_bar() {
        let area = Edges {
            top: Points(32.0),
            right: Points(3.0 * BUTTON_WIDTH),
            bottom: Points(0.0),
            left: Points(0.0),
        };
        let r = buttons_area(area, 800.0);
        assert_eq!(
            (r.left, r.top, r.right, r.bottom),
            (800.0 - 138.0, 0.0, 800.0, 32.0)
        );
    }
    use crate::{geom::rect, view::NshView};

    fn view(parent: &NshView, id: NodeId, kind: ViewKind, frame: Bounds<Points>) -> NshView {
        let v = NshView::new(id, kind);
        v.state_mut().frame = frame;
        v.insert_before(parent, None);
        v
    }

    fn pack(x: i32, y: i32) -> LPARAM {
        LPARAM(((x as i16 as u16 as usize) | ((y as i16 as u16 as usize) << 16)) as isize)
    }

    #[test]
    fn drag_rect_and_start_origin() {
        assert!(!past_drag_rect((100, 20), (100, 20), (4, 4)));
        assert!(!past_drag_rect((100, 20), (104, 24), (4, 4)));
        assert!(!past_drag_rect((100, 20), (96, 16), (4, 4)));
        assert!(past_drag_rect((100, 20), (105, 20), (4, 4)));
        assert!(past_drag_rect((100, 20), (95, 20), (4, 4)));
        assert!(past_drag_rect((100, 20), (100, 25), (4, 4)));
        assert!(past_drag_rect((100, 20), (100, 15), (4, 4)));
        assert_eq!(drag_start_origin((52, 52), (100, 20), (110, 25)), (62, 57));
        assert_eq!(drag_start_origin((52, 52), (100, 20), (92, 17)), (44, 49));
    }

    #[test]
    fn window_press_delivers_click_only_when_same_view_stays_draggable() {
        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 100.0);
        let bar = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(0.0, 0.0, 200.0, 40.0),
        );
        bar.state_mut().props.window_drag = Some(true);
        crate::input::props_changed(&surface, &bar);
        let label = view(&bar, 4, ViewKind::View, rect(10.0, 5.0, 80.0, 30.0));
        let other = view(&bar, 6, ViewKind::View, rect(100.0, 5.0, 80.0, 30.0));

        assert!(delivers_click(&label, Some(label.clone())));
        assert!(!delivers_click(&label, Some(other)));
        assert!(!delivers_click(&label, None));

        let hwnd = HWND::default();
        // Pressing on a child inside the drag region holds the innermost view
        // (and the pointer, for leaves and rechecks: [`held`]).
        assert!(!press_held(&surface, hwnd));
        assert!(hold_press(&surface, hwnd, (20, 15), (20.0, 15.0), LPARAM(0)).is_some());
        assert!(press_held(&surface, hwnd));
        // A move within the drag rectangle stays held.
        assert!(press_moved(&surface, hwnd, pack(22, 16)));
        assert!(surface.input.window_press.borrow().is_some());
        assert!(press_held(&surface, hwnd));
        assert!(press_released(&surface, hwnd, (22.0, 16.0)));
        assert!(surface.input.window_press.borrow().is_none());
        assert!(!press_held(&surface, hwnd));

        // A view appearing over the press point before release suppresses the click.
        assert!(hold_press(&surface, hwnd, (20, 15), (20.0, 15.0), LPARAM(0)).is_some());
        let overlay = view(&bar, 8, ViewKind::View, rect(0.0, 0.0, 200.0, 40.0));
        overlay.state_mut().props.window_drag = Some(true);
        crate::input::props_changed(&surface, &overlay);
        assert!(!delivers_click(
            &label,
            crate::input::drag_view(&surface, 20.0, 15.0)
        ));
        assert!(press_released(&surface, hwnd, (20.0, 15.0)));
        overlay.unparent();

        // Turning `windowDrag` off before release suppresses the click.
        assert!(hold_press(&surface, hwnd, (20, 15), (20.0, 15.0), LPARAM(0)).is_some());
        bar.state_mut().props.window_drag = Some(false);
        crate::input::props_changed(&surface, &bar);
        assert!(!delivers_click(
            &label,
            crate::input::drag_view(&surface, 20.0, 15.0)
        ));
        assert!(press_released(&surface, hwnd, (20.0, 15.0)));
        bar.state_mut().props.window_drag = Some(true);
        crate::input::props_changed(&surface, &bar);

        // Moving past the drag rectangle hands the press to the window move.
        assert!(hold_press(&surface, hwnd, (20, 15), (20.0, 15.0), LPARAM(0)).is_some());
        assert!(press_moved(&surface, hwnd, pack(30, 20)));
        assert!(surface.input.window_press.borrow().is_none());
        assert!(!press_held(&surface, hwnd));
        assert!(!press_released(&surface, hwnd, (30.0, 20.0)));

        // Losing capture drops the held press.
        assert!(hold_press(&surface, hwnd, (20, 15), (20.0, 15.0), LPARAM(0)).is_some());
        press_cancelled(&surface, hwnd);
        assert!(!press_held(&surface, hwnd));
        assert!(!press_released(&surface, hwnd, (20.0, 15.0)));

        // So does losing the foreground, and an app restart.
        assert!(hold_press(&surface, hwnd, (20, 15), (20.0, 15.0), LPARAM(0)).is_some());
        press_lost(&surface, hwnd);
        assert!(!press_held(&surface, hwnd));
        assert!(hold_press(&surface, hwnd, (20, 15), (20.0, 15.0), LPARAM(0)).is_some());
        reset_hover(&surface);
        assert!(!press_held(&surface, hwnd));
    }

    #[test]
    fn window_drag_right_click_delivers_context_menu_only_when_handled() {
        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 100.0);
        let bar = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(0.0, 0.0, 200.0, 40.0),
        );
        bar.state_mut().props.window_drag = Some(true);
        crate::input::props_changed(&surface, &bar);
        let hwnd = HWND::default();

        // Without an `onContextMenu` listener, fall through to `DefWindowProc`
        // so the standard Windows title-bar system menu still opens.
        assert!(nc_context_menu(&surface, hwnd, (20.0, 15.0)).is_none());
        assert!(nc_context_menu_up(&surface, hwnd).is_none());

        // With `onContextMenu`, consume both the press and its paired release.
        bar.state_mut().events.set(EventKind::ContextMenu, true);
        assert_eq!(
            nc_context_menu(&surface, hwnd, (20.0, 15.0)),
            Some(LRESULT(0))
        );
        assert_eq!(nc_context_menu_up(&surface, hwnd), Some(LRESULT(0)));
        assert!(nc_context_menu_up(&surface, hwnd).is_none());

        // Outside the `windowDrag` view, leave non-client right-clicks alone.
        assert!(nc_context_menu(&surface, hwnd, (20.0, 80.0)).is_none());

        // Losing activation, resetting hover, or destroying the window clears
        // any pending release suppression.
        assert_eq!(
            nc_context_menu(&surface, hwnd, (20.0, 15.0)),
            Some(LRESULT(0))
        );
        press_lost(&surface, hwnd);
        assert!(nc_context_menu_up(&surface, hwnd).is_none());

        assert_eq!(
            nc_context_menu(&surface, hwnd, (20.0, 15.0)),
            Some(LRESULT(0))
        );
        reset_hover(&surface);
        assert!(nc_context_menu_up(&surface, hwnd).is_none());

        assert_eq!(
            nc_context_menu(&surface, hwnd, (20.0, 15.0)),
            Some(LRESULT(0))
        );
        window_destroyed(&surface, hwnd);
        assert!(nc_context_menu_up(&surface, hwnd).is_none());
    }

    /// A role-only item reads the translated label, else the English
    /// default, with its shortcut after a tab.
    #[test]
    fn a_role_item_reads_the_translated_label() {
        let action = MenuAction {
            id: 1,
            label: String::new(),
            shortcut: MenuRole::Copy.shortcut(false),
            enabled: true,
            checked: None,
            role: Some(MenuRole::Copy),
            when: nsh_core::keymap::When::Always,
            icon: None,
            symbol: None,
            destructive: false,
            subtitle: None,
        };
        let text = |labels: &MenuLabels| String::from_utf16(&item_text(&action, labels)).unwrap();
        assert_eq!(text(&MenuLabels::default()), "Copy\tCtrl+C\0");
        let mut labels = MenuLabels::default();
        labels.roles.insert(MenuRole::Copy, "コピー".into());
        assert_eq!(text(&labels), "コピー\tCtrl+C\0");
    }

    fn tray_action(id: u32, label: &str, checked: Option<bool>) -> MenuItem {
        MenuItem::Action(MenuAction {
            id,
            label: label.into(),
            shortcut: None,
            enabled: true,
            checked,
            role: None,
            when: nsh_core::keymap::When::Always,
            icon: None,
            symbol: None,
            destructive: false,
            subtitle: None,
        })
    }

    /// A tray menu set again while open (#5106): new labels, states and ids
    /// keep its shape, so the open menu takes them in place; an item added
    /// or moved into a submenu changes it, so the open menu closes.
    #[test]
    fn a_tray_menu_set_again_keeps_its_shape_unless_its_items_change() {
        let tick = |n: u32| -> Vec<MenuItem> {
            vec![
                tray_action(n * 10 + 1, &format!("Tick {n}"), Some(n.is_multiple_of(2))),
                MenuItem::Separator,
                tray_action(n * 10 + 2, "Settings", None),
            ]
        };
        let (old, new) = (tick(1), tick(2));
        assert_eq!(menu_shape(&old), menu_shape(&new));
        let mut actions = Vec::new();
        menu_actions(&new, &mut actions);
        let ids: Vec<u32> = actions.iter().map(|a| a.id).collect();
        assert_eq!(ids, [21, 22], "numbered as `append` numbers them");

        // A separator more or less moves no command.
        let mut fewer = tick(3);
        fewer.remove(1);
        assert_eq!(menu_shape(&old), menu_shape(&fewer));

        let mut more = tick(3);
        more.push(tray_action(99, "Quit", None));
        assert_ne!(menu_shape(&old), menu_shape(&more));

        let nested = vec![
            tray_action(1, "Tick", None),
            MenuItem::Submenu {
                label: "More".into(),
                enabled: true,
                items: vec![tray_action(2, "Settings", None)],
                icon: None,
                symbol: None,
                inline: false,
            },
        ];
        assert_ne!(menu_shape(&old), menu_shape(&nested));
    }

    #[test]
    fn submenu_and_action_labels_escape_ampersands() {
        let decode = |utf16: Vec<u16>| String::from_utf16(&utf16).unwrap();
        assert_eq!(decode(submenu_text("Find & Replace")), "Find && Replace\0");
        assert_eq!(decode(submenu_text("A & B & C")), "A && B && C\0");
        assert_eq!(decode(submenu_text("&File")), "&&File\0");
        assert_eq!(decode(submenu_text("&&")), "&&&&\0");
        assert_eq!(decode(submenu_text("Plain")), "Plain\0");
        assert_eq!(decode(submenu_text("")), "\0");
        assert_eq!(decode(submenu_text("検索 & 置換")), "検索 && 置換\0");

        let action = MenuAction {
            id: 1,
            label: "Copy & Paste".into(),
            shortcut: MenuRole::Copy.shortcut(false),
            enabled: true,
            checked: None,
            role: None,
            when: nsh_core::keymap::When::Always,
            icon: None,
            symbol: None,
            destructive: false,
            subtitle: None,
        };
        assert_eq!(
            decode(item_text(&action, &MenuLabels::default())),
            "Copy && Paste\tCtrl+C\0"
        );
    }

    /// Reads the stored Win32 string and child submenu handle at `position`.
    fn menu_item_info(menu: HMENU, position: u32) -> (String, HMENU) {
        let mut buf = [0u16; 256];
        let mut info = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_STRING | MIIM_SUBMENU,
            dwTypeData: windows::core::PWSTR(buf.as_mut_ptr()),
            cch: buf.len() as u32 - 1,
            ..Default::default()
        };
        // SAFETY: queries a live menu created by this test with a local buffer.
        unsafe { GetMenuItemInfoW(menu, position, true, &mut info) }.unwrap();
        let text = String::from_utf16(&buf[..info.cch as usize]).unwrap();
        (text, info.hSubMenu)
    }

    #[test]
    fn appended_submenu_and_action_labels_escape_ampersands_in_win32_menus() {
        let items = vec![
            MenuItem::Submenu {
                label: "Find & Replace".into(),
                enabled: true,
                items: vec![
                    MenuItem::Submenu {
                        label: "Search & Filter".into(),
                        enabled: true,
                        items: vec![tray_action(1, "Save & Close", None)],
                        icon: None,
                        symbol: None,
                        inline: false,
                    },
                    tray_action(2, "Cut & Paste", None),
                ],
                icon: None,
                symbol: None,
                inline: false,
            },
            tray_action(3, "Undo & Redo", None),
        ];

        let mut entries = Vec::new();
        let mut icons = Vec::new();
        // SAFETY: creates, populates, queries, and destroys a Win32 popup menu on this thread.
        let popup = unsafe { CreatePopupMenu() }.unwrap();
        append(
            popup,
            &items,
            &MenuLabels::default(),
            &mut entries,
            &mut icons,
            true,
        );
        let (sub_label, sub_menu) = menu_item_info(popup, 0);
        let (nested_label, nested_menu) = menu_item_info(sub_menu, 0);
        let (nested_action_label, nested_action_sub) = menu_item_info(nested_menu, 0);
        let (child_action_label, child_action_sub) = menu_item_info(sub_menu, 1);
        let (top_action_label, top_action_sub) = menu_item_info(popup, 1);
        // SAFETY: destroys the popup menu and its attached submenus created above.
        unsafe { DestroyMenu(popup) }.unwrap();

        assert_eq!(sub_label, "Find && Replace");
        assert!(!sub_menu.is_invalid());
        assert_eq!(nested_label, "Search && Filter");
        assert!(!nested_menu.is_invalid());
        assert_eq!(nested_action_label, "Save && Close");
        assert!(nested_action_sub.is_invalid());
        assert_eq!(child_action_label, "Cut && Paste");
        assert!(child_action_sub.is_invalid());
        assert_eq!(top_action_label, "Undo && Redo");
        assert!(top_action_sub.is_invalid());

        // Menu bar top-level submenus also escape `&` (used by both the system
        // bar and dark-theme `WM_UAHDRAWMENUITEM` `DrawTextW`).
        let bar_items = vec![MenuItem::Submenu {
            label: "File & Export".into(),
            enabled: true,
            items: vec![tray_action(4, "Open & Edit", None)],
            icon: None,
            symbol: None,
            inline: false,
        }];
        let mut bar_entries = Vec::new();
        let mut bar_icons = Vec::new();
        // SAFETY: creates, populates, queries, and destroys a Win32 menu bar on this thread.
        let bar = unsafe { CreateMenu() }.unwrap();
        append(
            bar,
            &bar_items,
            &MenuLabels::default(),
            &mut bar_entries,
            &mut bar_icons,
            false,
        );
        let (bar_title, bar_sub) = menu_item_info(bar, 0);
        let (bar_item_label, _) = menu_item_info(bar_sub, 0);
        // SAFETY: destroys the menu bar and its attached submenu created above.
        unsafe { DestroyMenu(bar) }.unwrap();

        assert_eq!(bar_title, "File && Export");
        assert!(!bar_sub.is_invalid());
        assert_eq!(bar_item_label, "Open && Edit");
    }

    fn selectable_text(surface: &Surface) -> (NshView, NshView) {
        let area = NshView::new(2, ViewKind::View);
        area.state_mut().props.selectable_view = true;
        area.state_mut().events.set(EventKind::ContextMenu, true);
        area.insert_before(&surface.root, None);
        let text = NshView::new(4, ViewKind::Text);
        text.insert_before(&area, None);
        let content = AttributedText {
            text: "Selected text".into(),
            ..Default::default()
        };
        crate::text::set(
            &text,
            &Arc::new(content),
            &TextLayout(Arc::new(())),
            crate::geom::rect(0.0, 0.0, 100.0, 20.0),
        );
        (area, text)
    }

    /// A menu bar of the surface's window whose one item is `entry`.
    fn bar_of(surface: &Surface, entry: Entry) {
        surface.chrome.bars.borrow_mut().push(Bar {
            hwnd: surface.hwnd(),
            menu: HMENU::default(),
            entries: vec![entry],
            icons: MenuIcons::default(),
        });
    }

    fn selection(text: &NshView) -> Option<(u32, u32)> {
        text.state().text.as_ref().unwrap().area_range.get()
    }

    #[test]
    fn only_the_requested_popup_selects_its_context_area() {
        let surface = Surface::new(Environment::default());
        let (_, text) = selectable_text(&surface);
        assert!(crate::input::show_context_menu(&surface, &text));
        let popup = surface.chrome.app_popup(Arc::from([]), None);
        choose(
            &surface,
            surface.hwnd(),
            0,
            Some(MenuRole::SelectAll),
            popup.area.as_ref(),
        );
        assert_eq!(selection(&text), Some((0, 13)));
        crate::selectable_view::clear();

        // The request was consumed even if the popup was cancelled.
        let popup = surface.chrome.app_popup(Arc::from([]), None);
        choose(
            &surface,
            surface.hwnd(),
            0,
            Some(MenuRole::SelectAll),
            popup.area.as_ref(),
        );
        assert_eq!(selection(&text), None);
    }

    #[test]
    fn an_unopened_context_menu_cannot_take_over_bar_roles() {
        let surface = Surface::new(Environment::default());
        let (_, text) = selectable_text(&surface);
        bar_of(
            &surface,
            Entry {
                id: 0,
                role: Some(MenuRole::SelectAll),
            },
        );
        assert!(crate::input::show_context_menu(&surface, &text));
        menu_command(&surface, surface.hwnd(), 1);
        assert_eq!(selection(&text), None);
    }

    #[test]
    fn modifiers_keep_the_context_request_but_another_key_discards_it() {
        for vk in [0x10, 0x41] {
            let surface = Surface::new(Environment::default());
            let (_, text) = selectable_text(&surface);
            assert!(crate::input::show_context_menu(&surface, &text));
            crate::input::key(
                &surface,
                KeyEvent {
                    vk,
                    down: true,
                    repeat: true,
                    modifiers: Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                    scan: 0,
                    extended: false,
                    sys: false,
                    translated: false,
                    time: None,
                },
            );
            let popup = surface.chrome.app_popup(Arc::from([]), None);
            choose(
                &surface,
                surface.hwnd(),
                0,
                Some(MenuRole::SelectAll),
                popup.area.as_ref(),
            );
            assert_eq!(
                selection(&text),
                if vk == 0x10 { Some((0, 13)) } else { None }
            );
            crate::selectable_view::clear();
        }
    }

    #[test]
    fn an_accessibility_press_discards_an_unanswered_context_request() {
        let surface = Surface::new(Environment::default());
        let (_, text) = selectable_text(&surface);
        assert!(crate::input::show_context_menu(&surface, &text));
        let button = NshView::new(8, ViewKind::View);
        button.state_mut().events.set(EventKind::Press, true);
        button.insert_before(&surface.root, None);
        assert!(crate::access::activate(&surface, &button));
        let popup = surface.chrome.app_popup(Arc::from([]), None);
        choose(
            &surface,
            surface.hwnd(),
            0,
            Some(MenuRole::SelectAll),
            popup.area.as_ref(),
        );
        assert_eq!(selection(&text), None);
    }

    #[test]
    fn a_bar_action_cannot_open_a_popup_for_an_old_context_request() {
        let surface = Surface::new(Environment::default());
        let (_, text) = selectable_text(&surface);
        assert!(crate::input::show_context_menu(&surface, &text));
        bar_of(&surface, Entry { id: 7, role: None });
        menu_command(&surface, surface.hwnd(), 1);
        let popup = surface.chrome.app_popup(Arc::from([]), None);
        choose(
            &surface,
            surface.hwnd(),
            0,
            Some(MenuRole::SelectAll),
            popup.area.as_ref(),
        );
        assert_eq!(selection(&text), None);
    }

    #[test]
    fn a_context_request_belongs_to_its_surface() {
        let first = Surface::new(Environment::default());
        let (_, text) = selectable_text(&first);
        assert!(crate::input::show_context_menu(&first, &text));
        let second = Surface::new(Environment::default());
        let popup = second.chrome.app_popup(Arc::from([]), None);
        choose(
            &second,
            second.hwnd(),
            0,
            Some(MenuRole::SelectAll),
            popup.area.as_ref(),
        );
        assert_eq!(selection(&text), None);
    }

    const CLIENT: RECT = RECT {
        left: 0,
        top: 0,
        right: 800,
        bottom: 600,
    };

    fn point(x: i32, y: i32) -> POINT {
        POINT { x, y }
    }

    #[test]
    fn drag_to_button_keeps_content_hover_but_borders_and_drawn_buttons_leave() {
        // The client area, and the views answering as the frame.
        assert!(content_hit(HTCLIENT, HTCLIENT, false, true));
        for code in [HTCAPTION, HTCLOSE, HTMINBUTTON, HTMAXBUTTON] {
            assert!(content_hit(code, code, false, true));
        }
        // A `windowResize` view answers a border's code: it is the app's.
        for code in [HTLEFT, HTTOP, HTBOTTOMRIGHT, HTTOPLEFT] {
            assert!(content_hit(code, code, false, true));
        }
        // The window's own border answers the same codes over an ordinary
        // view or a drag region: it is not.
        for view in [HTCLIENT, HTCAPTION] {
            for code in [HTTOP, HTBOTTOMRIGHT, HTLEFT] {
                assert!(!content_hit(code, view, false, true));
            }
        }
        for code in [HTNOWHERE, HTTRANSPARENT as u32] {
            assert!(!content_hit(code, HTCLIENT, false, true));
        }
        // A drawn caption button over a drag region.
        assert!(!content_hit(HTCLOSE, HTCAPTION, true, true));
        assert!(!content_hit(HTCLOSE, HTCLOSE, true, true));
    }

    #[test]
    fn the_system_title_bar_is_not_the_apps_content() {
        // The client area's edges: left and top are inside, right and
        // bottom are the first pixels outside.
        assert!(in_client(point(0, 0), CLIENT));
        assert!(in_client(point(799, 599), CLIENT));
        assert!(!in_client(point(800, 300), CLIENT));
        assert!(!in_client(point(400, 600), CLIENT));
        assert!(!in_client(point(-1, 300), CLIENT));
        // A window that is gone has no client area.
        assert!(!in_client(point(0, 0), RECT::default()));
        // The system's caption and its buttons answer as a `windowDrag` or
        // `windowControl` view does, above the client area; such a view is
        // inside it, with the system title bar or without.
        let caption = point(400, -12);
        let drag_view = point(400, 12);
        for code in [HTCAPTION, HTMINBUTTON, HTMAXBUTTON, HTCLOSE] {
            assert!(!content_hit(code, code, false, in_client(caption, CLIENT)));
            assert!(content_hit(code, code, false, in_client(drag_view, CLIENT)));
        }
    }

    /// A window as [`track`] keeps it: its tracking, what its views heard
    /// last, whether its recheck timer runs, whether the last message
    /// looked where the pointer is, and whether the system holds the
    /// pointer ([`held`]).
    #[derive(Default)]
    struct Window {
        tracking: Tracking,
        hovered: bool,
        timer: bool,
        looked: bool,
        held: bool,
    }

    impl Window {
        /// Over an ordinary view, its first move heard.
        fn over_client() -> Self {
            let mut window = Window::default();
            let step = window.send(Mouse::ClientMove { content: true }, None);
            assert_eq!(step.track, Some(Area::Client));
            window
        }

        /// Handles `mouse` with the pointer at `content` now.
        fn send(&mut self, mouse: Mouse, content: Option<u32>) -> Step {
            let mut looked = false;
            let step = self.tracking.step(mouse, self.held, || {
                looked = true;
                content
            });
            self.looked = looked;
            match step.heard {
                Heard::Here => self.hovered = true,
                Heard::Left => self.hovered = false,
                Heard::Nothing => {}
            }
            if matches!(mouse, Mouse::ClientLeave | Mouse::NcLeave) {
                assert_eq!(step.track, None, "a leave never tracks again");
            }
            self.timer |= step.recheck_later;
            step
        }

        /// The recheck timer fires, once.
        fn recheck(&mut self, content: Option<u32>) -> Step {
            assert!(std::mem::take(&mut self.timer), "no recheck was asked for");
            self.send(Mouse::Recheck, content)
        }

        fn tracked(&self) -> bool {
            self.tracking.client || self.tracking.nc.is_some()
        }

        /// Handles `first` and what follows from it as the system answers,
        /// with the pointer resting at `content`: while `bounces` is above
        /// zero, tracking armed is ended at once by a leave the system
        /// posts (it has not caught up with the pointer, or holds it); a
        /// recheck asked for runs. What the views heard, in order; panics
        /// unless it comes to rest.
        fn settle(&mut self, first: Mouse, content: Option<u32>, mut bounces: usize) -> Vec<Heard> {
            let mut queue = std::collections::VecDeque::from([first]);
            let mut heard = Vec::new();
            for _ in 0..1000 {
                let Some(mouse) = queue.pop_front() else {
                    return heard;
                };
                let step = if matches!(mouse, Mouse::Recheck) {
                    self.recheck(content)
                } else {
                    self.send(mouse, content)
                };
                if step.heard != Heard::Nothing {
                    heard.push(step.heard);
                }
                if let Some(area) = step.track
                    && bounces > 0
                {
                    bounces -= 1;
                    queue.push_back(match area {
                        Area::Client => Mouse::ClientLeave,
                        Area::NonClient => Mouse::NcLeave,
                    });
                }
                if step.recheck_later {
                    queue.push_back(Mouse::Recheck);
                }
            }
            panic!("the leaves and rechecks never came to rest");
        }
    }

    const ON_VIEW: Mouse = Mouse::NcMove {
        code: HTCAPTION,
        on_view: true,
    };

    #[test]
    fn a_drag_region_and_a_button_hand_the_hover_to_each_other() {
        let mut window = Window::over_client();
        // Onto the drag region: its move tracks the non-client area, then
        // the client area's leave comes and finds the pointer there.
        let step = window.send(ON_VIEW, None);
        assert_eq!(
            (step.track, step.heard),
            (Some(Area::NonClient), Heard::Here)
        );
        // The move told the views: the leave adds nothing at that point.
        let step = window.send(Mouse::ClientLeave, Some(HTCAPTION));
        assert_eq!(step.heard, Heard::Nothing);
        assert!(window.hovered && window.tracking.view_hover && !window.timer);
        // Back to the button: its move tracks the client area, so the
        // non-client leave after it has nothing to do.
        window.send(Mouse::ClientMove { content: true }, None);
        let step = window.send(Mouse::NcLeave, Some(HTCLIENT));
        assert_eq!(step.heard, Heard::Nothing);
        assert!(window.hovered && !window.looked && !window.timer);
        // Out of the window from there.
        window.send(Mouse::ClientLeave, None);
        assert!(!window.hovered && !window.timer);
    }

    #[test]
    fn a_hover_kept_by_a_client_leave_ends_with_the_non_client_leave() {
        // Client, a side border (no view: the views hear nothing), back in
        // the client before the queued client leave runs: the views stay
        // hovered, and the border's tracking is left to end it.
        let mut window = Window::over_client();
        let border = Mouse::NcMove {
            code: HTLEFT,
            on_view: false,
        };
        assert_eq!(window.send(border, None).heard, Heard::Nothing);
        window.send(Mouse::ClientLeave, Some(HTCLIENT));
        assert!(window.hovered && !window.timer);
        // Out of the window before a client move is retrieved: the border's
        // leave says so.
        window.send(Mouse::NcLeave, None);
        assert!(window.looked && !window.hovered && !window.timer);
    }

    #[test]
    fn a_recheck_waits_for_the_queued_moves() {
        // As above, but the border's leave finds the pointer still in the
        // client area, whose move is still to come: nothing is tracked, so
        // a recheck is asked for.
        let mut window = Window::over_client();
        window.send(
            Mouse::NcMove {
                code: HTLEFT,
                on_view: false,
            },
            None,
        );
        window.send(Mouse::ClientLeave, Some(HTCLIENT));
        let step = window.send(Mouse::NcLeave, Some(HTCLIENT));
        assert_eq!(step.heard, Heard::Nothing);
        assert!(window.hovered && window.timer && !window.tracked());
        // The move comes first and tracks the client area: the recheck
        // has nothing to do and does not look.
        window.send(Mouse::ClientMove { content: true }, None);
        let step = window.recheck(None);
        assert_eq!((step.track, step.heard), (None, Heard::Nothing));
        assert!(!window.looked && window.hovered);
    }

    #[test]
    fn the_last_leave_keeping_the_hover_untracked_is_rechecked() {
        // Over a drag region, tracked there. Into the client area and back
        // before either move is dispatched: the system took the client
        // move (and posted the non-client leave), and neither move arms
        // the destination's tracking.
        let mut window = Window::default();
        window.send(ON_VIEW, None);
        let step = window.send(Mouse::NcLeave, Some(HTCAPTION));
        assert_eq!(step.heard, Heard::Nothing);
        assert!(window.hovered && !window.tracked() && window.timer);
        // The pointer leaves the window with no move dispatched: no leave
        // can come, the recheck ends the hover.
        let step = window.recheck(None);
        assert_eq!((step.track, step.heard), (None, Heard::Left));
        assert!(!window.hovered && !window.tracking.view_hover && !window.timer);

        // Or it rests on the drag region: the recheck tracks it there, and
        // leaving it later ends the hover.
        let mut window = Window::default();
        window.send(ON_VIEW, None);
        window.send(Mouse::NcLeave, Some(HTCAPTION));
        let step = window.recheck(Some(HTCAPTION));
        assert_eq!(
            (step.track, step.heard),
            (Some(Area::NonClient), Heard::Nothing)
        );
        assert!(window.tracking.view_hover);
        window.send(Mouse::NcLeave, None);
        assert!(!window.hovered && !window.timer);

        // The same from the client area: a button, a drag region, the
        // button again before the drag region's move is dispatched.
        let mut window = Window::over_client();
        window.send(Mouse::ClientLeave, Some(HTCLIENT));
        assert!(window.hovered && window.timer);
        let step = window.recheck(Some(HTCLIENT));
        assert_eq!(
            (step.track, step.heard),
            (Some(Area::Client), Heard::Nothing)
        );
        assert!(!window.tracking.view_hover);
        window.send(Mouse::ClientLeave, None);
        assert!(!window.hovered && !window.timer);
    }

    #[test]
    fn a_recheck_tracking_where_the_system_disagrees_waits_again() {
        // The recheck's tracking posts a leave at once when the system has
        // not caught up: that leave asks for another recheck, after the
        // queued input, and never tracks again itself.
        let mut window = Window::over_client();
        window.send(Mouse::ClientLeave, Some(HTCLIENT));
        window.recheck(Some(HTCLIENT));
        window.send(Mouse::ClientLeave, Some(HTCLIENT));
        assert!(window.hovered && window.timer);
        window.recheck(None);
        assert!(!window.hovered && !window.timer);
    }

    #[test]
    fn a_move_to_another_non_client_code_tracks_again() {
        // The bar, then a `windowControl` view in it: Windows may end the
        // tracking when the code changes, so the move tracks again.
        let mut window = Window::default();
        assert_eq!(window.send(ON_VIEW, None).track, Some(Area::NonClient));
        assert_eq!(window.send(ON_VIEW, None).track, None);
        let close = Mouse::NcMove {
            code: HTCLOSE,
            on_view: true,
        };
        let step = window.send(close, None);
        assert_eq!(
            (step.track, step.heard),
            (Some(Area::NonClient), Heard::Here)
        );
        assert_eq!(window.tracking.nc, Some(HTCLOSE));
        // Off the views onto a border: the views hear a leave.
        let border = Mouse::NcMove {
            code: HTTOP,
            on_view: false,
        };
        let step = window.send(border, None);
        assert_eq!(
            (step.track, step.heard),
            (Some(Area::NonClient), Heard::Left)
        );
        assert!(!window.tracking.view_hover);
    }

    #[test]
    fn a_client_move_off_the_client_area_is_a_leave() {
        // A window that cannot be moved answers its system title bar as
        // the client area: the views hear the pointer leave, and the client
        // area is still tracked for the leave out of the window.
        let mut window = Window::over_client();
        let step = window.send(Mouse::ClientMove { content: false }, None);
        assert_eq!((step.track, step.heard), (None, Heard::Left));
        assert!(!window.hovered && window.tracking.client);
        // Further moves there tell the views nothing.
        let step = window.send(Mouse::ClientMove { content: false }, None);
        assert_eq!(step.heard, Heard::Nothing);
        window.send(Mouse::ClientMove { content: true }, None);
        assert!(window.hovered);
    }

    #[test]
    fn a_leave_only_follows_a_hover() {
        // Off a view onto a border with nothing hovered: no leave.
        let mut window = Window::default();
        let border = Mouse::NcMove {
            code: HTTOP,
            on_view: false,
        };
        assert_eq!(window.send(border, None).heard, Heard::Nothing);
        // A leave whose look finds the pointer gone, with nothing
        // hovered: no leave either, and no recheck.
        let step = window.send(Mouse::NcLeave, None);
        assert_eq!((step.heard, step.recheck_later), (Heard::Nothing, false));
    }

    #[test]
    fn a_leave_finding_the_pointer_on_the_hovered_area_is_quiet() {
        // From a button onto the drag region around it: the drag region's
        // move tells the views, the button's leave after it finds the
        // pointer there and adds nothing.
        let mut window = Window::over_client();
        let heard = window.settle(ON_VIEW, Some(HTCAPTION), 0);
        assert_eq!(heard, [Heard::Here]);
        assert!(
            window
                .settle(Mouse::ClientLeave, Some(HTCAPTION), 0)
                .is_empty()
        );
        // Back: the same the other way.
        assert_eq!(
            window.settle(Mouse::ClientMove { content: true }, Some(HTCLIENT), 0),
            [Heard::Here]
        );
        assert!(window.settle(Mouse::NcLeave, Some(HTCLIENT), 0).is_empty());
    }

    #[test]
    fn a_held_pointer_hears_nothing_until_it_is_let_go() {
        // Pressed on a drag region, then moved: the system moves the
        // window, holding the pointer, and posts a leave again at once for
        // whatever is armed. The leaves arm nothing and ask for no recheck,
        // so they come to rest at once, and the views hear no move (their
        // buttons held for a press they never heard).
        let mut window = Window::default();
        window.send(ON_VIEW, None);
        window.held = true;
        for first in [Mouse::NcLeave, Mouse::ClientLeave, Mouse::Recheck] {
            // A recheck asked for before the hold fires during it.
            window.timer = matches!(first, Mouse::Recheck);
            assert!(window.settle(first, Some(HTCAPTION), usize::MAX).is_empty());
            assert!(!window.tracked() && !window.timer);
        }
        // Let go where it was: one recheck after the queued input, which
        // tracks the drag region again and tells the views once where the
        // pointer is. The system may end that tracking at once a few times
        // until it has caught up: each such leave is quiet.
        window.held = false;
        let step = window.send(Mouse::HoldEnded, None);
        assert!(step.recheck_later && step.track.is_none());
        assert_eq!(
            window.settle(Mouse::Recheck, Some(HTCAPTION), 5),
            [Heard::Here]
        );
        assert!(window.tracked() && !window.timer && window.hovered);
        assert!(!window.tracking.deferred);

        // Let go off the window (a snap moved it away): one leave.
        let mut window = Window::default();
        window.send(ON_VIEW, None);
        window.held = true;
        window.settle(Mouse::NcLeave, None, usize::MAX);
        window.held = false;
        window.send(Mouse::HoldEnded, None);
        assert_eq!(window.settle(Mouse::Recheck, None, 0), [Heard::Left]);
        assert!(!window.hovered && !window.timer);

        // Let go over an ordinary view: one move there.
        let mut window = Window::default();
        window.send(ON_VIEW, None);
        window.held = true;
        window.settle(Mouse::NcLeave, Some(HTCAPTION), usize::MAX);
        window.held = false;
        window.send(Mouse::HoldEnded, None);
        assert_eq!(
            window.settle(Mouse::Recheck, Some(HTCLIENT), 3),
            [Heard::Here]
        );
        assert!(window.tracking.client && !window.tracking.view_hover);

        // The system's move after the hold came first and tracks: it told
        // the views, and the recheck has nothing to do.
        let mut window = Window::default();
        window.send(ON_VIEW, None);
        window.held = true;
        window.settle(Mouse::NcLeave, Some(HTCAPTION), usize::MAX);
        window.held = false;
        window.send(Mouse::HoldEnded, None);
        window.send(ON_VIEW, None);
        let step = window.recheck(Some(HTCAPTION));
        assert_eq!((step.track, step.heard), (None, Heard::Nothing));
    }

    #[test]
    fn a_hold_ends_with_one_report_where_the_pointer_is() {
        // A press held on a drag region slid onto another view of it (both
        // `HTCAPTION`), with no leave and no move dispatched: the views
        // still hover the first. The hold's end tells them, once, though
        // the pointer is in the same area.
        let mut window = Window::default();
        window.send(ON_VIEW, None);
        window.send(Mouse::HoldEnded, None);
        let step = window.recheck(Some(HTCAPTION));
        assert_eq!((step.heard, step.after_hold), (Heard::Here, true));
        assert_eq!(step.track, None, "the drag region is tracked already");

        // A snap put a `windowControl` view under the pointer: tracked at
        // its code, and told once.
        let mut window = Window::default();
        window.send(ON_VIEW, None);
        window.held = true;
        window.settle(Mouse::NcLeave, Some(HTCAPTION), usize::MAX);
        window.held = false;
        window.send(Mouse::HoldEnded, None);
        assert_eq!(
            window.settle(Mouse::Recheck, Some(HTMAXBUTTON), 2),
            [Heard::Here]
        );
        assert_eq!(window.tracking.nc, Some(HTMAXBUTTON));

        // Ended twice (the move loop's end, then the press's): one report,
        // and the flag is consumed by it.
        let mut window = Window::default();
        window.send(ON_VIEW, None);
        window.send(Mouse::HoldEnded, None);
        window.send(Mouse::HoldEnded, None);
        assert_eq!(
            window.settle(Mouse::Recheck, Some(HTCAPTION), 0),
            [Heard::Here]
        );
        assert!(!window.tracking.deferred);
        // A later leave keeping the hover untracked is quiet again.
        assert!(window.settle(Mouse::NcLeave, Some(HTCAPTION), 3).is_empty());

        // A recheck while the system holds the pointer again keeps the
        // report for that hold's end.
        let mut window = Window::default();
        window.send(ON_VIEW, None);
        window.send(Mouse::HoldEnded, None);
        window.held = true;
        assert_eq!(window.recheck(Some(HTCAPTION)).heard, Heard::Nothing);
        assert!(window.tracking.deferred);
    }

    #[test]
    fn a_held_press_is_let_go_when_its_button_is_up() {
        // The move or size loop holds the pointer whatever the buttons say.
        assert_eq!(hold(true, false, false, false), Hold::Held);
        assert_eq!(hold(true, true, false, false), Hold::Held);
        // No press held: nothing holds it.
        assert_eq!(hold(false, false, true, true), Hold::Free);
        // A press held with its button down, or with its release still in
        // the queue (the release ends it, with its click).
        assert_eq!(hold(false, true, true, false), Hold::Held);
        assert_eq!(hold(false, true, false, true), Hold::Held);
        // Its button went up and no release is coming: the window lost the
        // foreground while pressed.
        assert_eq!(hold(false, true, false, false), Hold::Stale);
    }

    #[test]
    fn a_restarted_app_hears_the_hover_again() {
        // The app restarts with new views while the pointer rests on the
        // drag region: the next look tells them, and nothing is left to
        // report for an old hold.
        let mut window = Window::default();
        window.send(ON_VIEW, None);
        window.send(Mouse::HoldEnded, None);
        window.tracking.forget();
        window.hovered = false;
        assert!(!window.tracking.deferred);
        let step = window.send(Mouse::ClientLeave, Some(HTCAPTION));
        assert_eq!(step.heard, Heard::Here);
        assert!(!step.after_hold);
    }

    #[nsh_core::prelude::component]
    fn RefreshTray() -> impl nsh_core::prelude::IntoElement {
        use nsh_core::element::desktop::{MenuItem, set_tray, tray};

        set_tray(tray().menu([MenuItem::new("Old")]).on_menu_open(|| {
            let opened = std::cell::Cell::new(false);
            set_tray(
                tray()
                    .menu([MenuItem::new("Updated")])
                    .on_menu_open(move || {
                        if opened.replace(true) {
                            set_tray(None);
                        }
                    }),
            );
        }));
        nsh_core::prelude::view()
    }

    #[test]
    fn tray_popup_waits_for_the_apps_update() {
        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        surface.start(nsh_engine::EngineConfig::new(
            nsh_core::element::Root::new::<RefreshTray>(|| ()),
        ));
        let drain = || {
            let (tx, rx) = crossbeam_channel::bounded(1);
            surface.control(|c| c.flush(move |_| tx.send(()).unwrap()));
            rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            surface.drain();
        };
        let activate = |x| {
            crate::tray::message(
                &surface,
                app.hwnd(),
                WPARAM(x),
                LPARAM(WM_CONTEXTMENU as isize),
            );
        };
        drain();
        activate(42);
        activate(99);
        assert!(surface.chrome.popup.borrow().is_none());
        drain();
        // Inspect what WM_NSH_MENU will show without entering its modal loop.
        let popup = surface.chrome.popup.take().expect("tray popup queued");
        assert_eq!(popup.at, PopupAnchor::Screen(POINT { x: 42, y: 0 }));
        assert!(matches!(&popup.items[0], MenuItem::Action(a) if a.label == "Updated"));

        // Without another SetTray, the current menu still opens.
        activate(42);
        drain();
        let unchanged = surface.chrome.popup.take().expect("tray popup queued");
        assert_eq!(unchanged.items, popup.items);

        // Removing the icon in the next handler cancels that opening.
        activate(42);
        drain();
        assert!(surface.chrome.popup.borrow().is_none());
        app.stop();
        // SAFETY: the window belongs to this test thread.
        unsafe {
            let _ = DestroyWindow(app.hwnd());
        }
    }

    #[test]
    fn tray_popup_keeps_raw_screen_anchor_across_monitors_and_dpi() {
        use nsh_core::desktop::{MenuAction, MenuItem, Tray};

        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        let mut tray = Tray::default();
        tray.menu = vec![MenuItem::Action(MenuAction {
            id: 1,
            label: "Open".into(),
            subtitle: None,
            shortcut: None,
            enabled: true,
            checked: None,
            role: None,
            when: nsh_core::keymap::When::Always,
            icon: None,
            symbol: None,
            destructive: false,
        })]
        .into();
        crate::tray::set(&surface, Some(&tray));

        // Pack negative multi-monitor coordinates into `WM_NSH_TRAY`'s `wparam`
        // as `Shell_NotifyIconW` (`NOTIFYICON_VERSION_4`) delivers them.
        let anchor = POINT { x: -320, y: 1040 };
        let wparam = WPARAM(((anchor.y as u16 as usize) << 16) | (anchor.x as u16 as usize));
        crate::tray::message(
            &surface,
            app.hwnd(),
            wparam,
            LPARAM(WM_CONTEXTMENU as isize),
        );

        // Resolve against a second window positioned away from (0, 0) to prove
        // `PopupAnchor::Screen` is invariant to the focused window's origin/DPI.
        let other = crate::window::create(&surface, "NSH tray peer", (200, 120), None, false)
            .expect("second window");
        // SAFETY: moves this test's own window without activating it.
        unsafe {
            let _ = SetWindowPos(
                other,
                None,
                300,
                250,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }

        {
            let queued = surface.chrome.popup.borrow();
            let queued = queued.as_ref().expect("tray popup queued");
            assert!(queued.tray);
            assert_eq!(queued.at, PopupAnchor::Screen(anchor));
            assert_eq!(popup_screen_point(&surface, other, queued.at), anchor);
        }

        crate::tray::set(&surface, None);
        assert!(surface.chrome.popup.borrow().is_none());
        app.stop();
        // SAFETY: both windows belong to this test thread.
        unsafe {
            let _ = DestroyWindow(other);
            let _ = DestroyWindow(app.hwnd());
        }
    }

    #[test]
    fn open_edit_menu_in_app_window_resolves_screen_anchor_once() {
        use nsh_core::{EditAction, ViewKind, desktop::DesktopCommand};

        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        let window_root = NshView::new(90, ViewKind::Modal);
        window_root.insert_before(&surface.root, None);
        crate::app_window::command(
            &surface,
            window_root.id(),
            Some(&window_root),
            &DesktopCommand::OpenWindow(Default::default()),
        );
        let app_hwnd = crate::app_window::hwnd_of(&surface, window_root.id()).unwrap();
        // SAFETY: moves this test's own AppWindow to a non-origin screen position.
        unsafe {
            let _ = SetWindowPos(
                app_hwnd,
                None,
                260,
                180,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        let field = NshView::new(91, ViewKind::Input);
        field.insert_before(&window_root, None);

        let bounds = crate::geom::rect(24.0, 36.0, 120.0, 28.0);
        crate::text_input::open_edit_menu(&surface, &field, bounds, &[EditAction::Copy]);

        let scale = scale_of(&surface, app_hwnd);
        let mut expected = POINT {
            x: (bounds.origin.x.0 * scale).round() as i32,
            y: (bounds.origin.y.0 * scale).round() as i32,
        };
        // SAFETY: queries client-to-screen on this test's own window.
        let _ = unsafe { windows::Win32::Graphics::Gdi::ClientToScreen(app_hwnd, &mut expected) };

        {
            let queued = surface.chrome.popup.borrow();
            let queued = queued.as_ref().expect("edit menu queued");
            assert!(queued.edit_menu);
            assert_eq!(queued.at, PopupAnchor::Screen(expected));
            assert_eq!(popup_screen_point(&surface, app_hwnd, queued.at), expected);
        }
        #[cfg(feature = "dev")]
        {
            assert!(edit_menu_open(&surface));
            close_edit_menu(&surface);
            assert!(!edit_menu_open(&surface));
            surface.chrome.tracking_edit_menu.set(true);
            assert!(edit_menu_open(&surface));
            surface.chrome.tracking_edit_menu.set(false);
            assert!(!edit_menu_open(&surface));
        }

        app.stop();
        // SAFETY: host window belongs to this test thread.
        unsafe {
            let _ = DestroyWindow(app.hwnd());
        }
    }

    #[test]
    fn stale_wm_nsh_menu_without_pending_popup_does_not_cancel_active_menu() {
        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        // With no queued popup in `surface.chrome.popup`, a redundant `WM_NSH_MENU`
        // (such as a leftover `ICON_WAIT` timer) must be a no-op and must not
        // set `app_popup_ended` or touch any active popup.
        surface.chrome.tracking_app_popup.set(true);
        show_popup(&surface, app.hwnd());
        assert!(!surface.chrome.app_popup_ended.get());
        surface.chrome.tracking_app_popup.set(false);

        app.stop();
        // SAFETY: host window belongs to this test thread.
        unsafe {
            let _ = DestroyWindow(app.hwnd());
        }
    }

    #[test]
    fn shortcut_respects_when_editing_ime_drop_char_and_numpad_keys() {
        use nsh_core::{
            EventMask, MountItem, ViewKind,
            desktop::{MenuAction, MenuItem, Shortcut},
            keymap::When,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            MSG, PM_NOREMOVE, PeekMessageW, PostMessageW, WM_CHAR, WM_IME_STARTCOMPOSITION,
        };

        // `matched_shortcut_key` maps numpad keys while `shortcut_key` stays
        // primary-keyboard-only so `global_shortcut` reverse lookups stay unchanged.
        assert_eq!(matched_shortcut_key(VK_ADD.0), Some(Key::Char('=')));
        assert_eq!(matched_shortcut_key(VK_SUBTRACT.0), Some(Key::Char('-')));
        assert_eq!(matched_shortcut_key(VK_NUMPAD0.0), Some(Key::Char('0')));
        assert_eq!(matched_shortcut_key(VK_NUMPAD9.0), Some(Key::Char('9')));
        assert_eq!(shortcut_key(VK_ADD.0), None);
        assert_eq!(shortcut_key(VK_SUBTRACT.0), None);
        assert_eq!(shortcut_key(VK_NUMPAD0.0), None);

        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        surface.record_events();

        let action = |id: u32, spec: &str, when: When| {
            MenuItem::Action(MenuAction {
                id,
                label: format!("Item {id}"),
                shortcut: Some(Shortcut::parse(spec, false).unwrap()),
                enabled: true,
                checked: None,
                role: None,
                when,
                icon: None,
                symbol: None,
                destructive: false,
                subtitle: None,
            })
        };
        command(
            &surface,
            &DesktopCommand::SetMenu(Some(
                vec![MenuItem::Submenu {
                    label: "View".into(),
                    enabled: true,
                    items: vec![
                        action(1, "ctrl+plus", When::Always),
                        action(2, "ctrl+-", When::Always),
                        action(3, "ctrl+0", When::Always),
                        action(4, "k", When::NotEditing),
                        action(5, "a", When::Auto),
                        action(6, "ctrl+k", When::Auto),
                    ],
                    icon: None,
                    symbol: None,
                    inline: false,
                }]
                .into(),
            )),
        );

        let key = |vk: u16, ctrl: bool, translated: bool| KeyEvent {
            vk,
            down: true,
            repeat: false,
            modifiers: Modifiers {
                ctrl,
                ..Default::default()
            },
            scan: 0,
            extended: false,
            sys: false,
            translated,
            time: None,
        };

        // Numpad zoom shortcuts fire menu items 1, 2, 3.
        assert!(shortcut(&surface, &key(VK_ADD.0, true, false)));
        assert!(shortcut(&surface, &key(VK_SUBTRACT.0, true, false)));
        assert!(shortcut(&surface, &key(VK_NUMPAD0.0, true, false)));
        let fired: Vec<u32> = surface
            .take_events()
            .into_iter()
            .filter_map(|(_, kind, payload)| match (kind, payload) {
                (EventKind::Menu, EventPayload::Map(map)) => map.iter().find_map(|(k, v)| {
                    (*k == "id").then_some(match v {
                        PayloadValue::Number(n) => *n as u32,
                        _ => 0,
                    })
                }),
                _ => None,
            })
            .collect();
        assert_eq!(fired, vec![1, 2, 3]);

        // Focus an IME-enabled view (editing == true) so `When::NotEditing` and
        // text-editing `When::Auto` shortcuts do not hijack input, while
        // non-editing `When::Auto` (`Ctrl+K`) still fires and drops queued `WM_CHAR`.
        let mut events = EventMask::default();
        events.set(EventKind::TextInput, true);
        events.set(EventKind::CompositionChange, true);
        {
            let mut m = surface.mounter.borrow_mut();
            for item in [
                MountItem::Create {
                    id: 50,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 50,
                    before: None,
                },
                MountItem::Frame {
                    id: 50,
                    frame: crate::geom::rect(0.0, 0.0, 200.0, 40.0),
                },
                MountItem::Events { id: 50, events },
            ] {
                m.apply(&surface, &item);
            }
        }
        let ime_view = surface.view(50).expect("ime view");
        ime_view.state_mut().props.focusable = Some(true);
        assert!(crate::keyboard::focus_control(&surface, &ime_view));
        assert!(crate::keymap::is_editing(&surface, ROOT_ID));
        surface.take_events();

        assert!(!shortcut(&surface, &key(0x4B, false, false))); // 'k' (NotEditing)
        assert!(!shortcut(&surface, &key(0x41, false, false))); // 'a' (Auto, edits_text)
        assert!(surface.take_events().is_empty());

        // Translated shortcut must drain the queued `WM_CHAR` for the window.
        // SAFETY: posts to this test's own window queue.
        unsafe {
            let _ = PostMessageW(Some(app.hwnd()), WM_CHAR, WPARAM('k' as usize), LPARAM(0));
        }
        assert!(shortcut(&surface, &key(0x4B, true, true))); // Ctrl+K (Auto, !edits_text)
        let mut msg = MSG::default();
        // SAFETY: peeks this test's own window queue.
        let leftover =
            unsafe { PeekMessageW(&mut msg, Some(app.hwnd()), WM_CHAR, WM_CHAR, PM_NOREMOVE) };
        assert!(
            !leftover.as_bool(),
            "matched shortcut must drop queued WM_CHAR"
        );
        surface.take_events();

        // While IME composition is active, even `When::Always` menu shortcuts wait.
        let _ = crate::text_input::ime(
            &surface,
            app.hwnd(),
            WM_IME_STARTCOMPOSITION,
            WPARAM(0),
            LPARAM(0),
        );
        assert!(crate::text_input::composing_focused_in(&surface, ROOT_ID));
        surface.take_events();
        assert!(!shortcut(&surface, &key(VK_ADD.0, true, false)));
        assert!(surface.take_events().is_empty());

        app.stop();
        // SAFETY: host window belongs to this test thread.
        unsafe {
            let _ = DestroyWindow(app.hwnd());
        }
    }

    #[test]
    fn nc_lbuttonup_on_htcaption_clears_caption_button_pressed_state() {
        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        let hwnd = app.hwnd();
        let shell = crate::window::shell(hwnd).expect("window shell");

        // Press Close button -> pressed == HTCLOSE.
        assert!(
            nc_mouse(
                &surface,
                hwnd,
                WM_NCLBUTTONDOWN,
                WPARAM(HTCLOSE as usize),
                LPARAM(0)
            )
            .is_some()
        );
        assert_eq!(shell.pressed.get(), HTCLOSE);

        // Release after dragging sideways onto HTCAPTION -> pressed must clear.
        assert!(
            nc_mouse(
                &surface,
                hwnd,
                WM_NCLBUTTONUP,
                WPARAM(HTCAPTION as usize),
                LPARAM(0)
            )
            .is_none()
        );
        assert_eq!(shell.pressed.get(), 0);

        // Window deactivation also clears any pressed caption button state.
        shell.pressed.set(HTMAXBUTTON);
        let _ = nc_activate(&surface, hwnd, WPARAM(0), LPARAM(0));
        assert_eq!(shell.pressed.get(), 0);

        // Client mouse movement also clears any lingering pressed state.
        shell.pressed.set(HTMINBUTTON);
        client_mouse_moved(&surface, hwnd);
        assert_eq!(shell.pressed.get(), 0);

        // `press_lost` (e.g. `WM_CANCELMODE`, window resize/activation loss) also clears `pressed`.
        shell.pressed.set(HTCLOSE);
        press_lost(&surface, hwnd);
        assert_eq!(shell.pressed.get(), 0);

        app.stop();
        // SAFETY: host window belongs to this test thread.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}
