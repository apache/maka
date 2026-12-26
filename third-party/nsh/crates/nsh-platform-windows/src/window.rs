//! The Win32 side of a surface: its window, the window procedure, wake-ups
//! from other threads and the frame ticker.
//!
//! - Each surface draws into one window ([`create`]): top-level for
//!   [`crate::run_app`], or a child of the embedding app's window.
//!   A plugin only receives messages here and draws into a DComp portal.
//!   `GWLP_USERDATA` holds a [`WindowData`] that finds the surface.
//! - The engine thread wakes the surface with [`WM_NSH_WAKE`] ([`wake`]);
//!   worker threads run closures on a UI thread with [`UiThread::invoke`]
//!   (each UI thread has a message-only dispatcher window of its own).
//! - [`Ticker`] paces animation frames: a thread waits for the compositor's
//!   next frame (`DwmFlush`) and posts [`WM_NSH_TICK`], one at a time;
//!   while nothing composes it posts none.
//! - Mouse, touch and pen input becomes [`crate::input::PointerEvent`]s
//!   (with capture while a button is down, and double-click counting),
//!   the wheel [`crate::input::WheelEvent`]s, keys
//!   [`crate::input::KeyEvent`]s: the focused custom view hears them as
//!   `KeyDown` / `KeyUp` ([`crate::keyboard`]); characters and IME
//!   messages go to the focused field ([`crate::text_input`]).

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    rc::{Rc, Weak},
    sync::{
        Arc, LazyLock, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use nsh_core::{NodeId, ROOT_ID};
use windows::{
    Win32::{
        Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{
                DWMWA_CLOAK, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmFlush, DwmGetWindowAttribute,
                DwmSetWindowAttribute,
            },
            Gdi::{
                BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, GetDC,
                GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO,
                MonitorFromWindow, PAINTSTRUCT, ReleaseDC, ScreenToClient, UpdateWindow,
                ValidateRect,
            },
        },
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::{
            Controls::WM_MOUSELEAVE,
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
            Input::{
                KeyboardAndMouse::{
                    GetAsyncKeyState, GetFocus, GetKeyState, ReleaseCapture, SetCapture, SetFocus,
                    VIRTUAL_KEY, VK_CONTROL, VK_LBUTTON, VK_LWIN, VK_MBUTTON, VK_MENU, VK_RBUTTON,
                    VK_RWIN, VK_SHIFT, VK_XBUTTON1, VK_XBUTTON2,
                },
                Pointer::{GetPointerInfo, POINTER_INFO},
            },
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

use crate::{
    chrome::{Heard, Mouse},
    input::{KeyEvent, Modifiers, PointerEvent, PointerKind, WheelEvent},
    surface::Surface,
};

/// The engine sent something ([`Surface::drain`]).
pub(crate) const WM_NSH_WAKE: u32 = WM_APP + 1;
/// A frame of the ticker ([`Surface::tick`]).
pub(crate) const WM_NSH_TICK: u32 = WM_APP + 2;
/// A closure from another thread waits in [`CALLS`] ([`UiThread::invoke`]).
/// No payload crosses the window: any process of the session can post this.
const WM_NSH_CALL: u32 = WM_APP + 3;
/// A context menu to show ([`crate::chrome::show_popup`]).
pub(crate) const WM_NSH_MENU: u32 = WM_APP + 4;
/// The embedding app's root window was moved, shown, hidden, minimized or
/// restored ([`observe_root`]); `wparam` is non-zero when its position
/// changed (`SWP_NOMOVE` unset).
const WM_NSH_ROOT: u32 = WM_APP + 5;
/// The system tray's notifications ([`crate::tray`]).
pub(crate) const WM_NSH_TRAY: u32 = WM_APP + 6;
/// Closes the window, past its `closeOnPress` (`Request(Close)`, `Quit`,
/// a close press the policy let through): after the message being handled.
pub(crate) const WM_NSH_CLOSE: u32 = WM_APP + 7;
/// The engine handled the main window's close press; `wparam` names it
/// ([`crate::window_close`]).
pub(crate) const WM_NSH_CLOSE_HANDLED: u32 = WM_APP + 8;
/// A window of the app's own has its first frame laid out: it shows
/// ([`crate::app_window`]).
pub(crate) const WM_NSH_SHOW: u32 = WM_APP + 9;
/// A window of the app's own lost the focus: `closeOnBlur` is read once
/// the activation settled ([`crate::app_window`]).
pub(crate) const WM_NSH_BLUR: u32 = WM_APP + 10;
/// A window's swap chain has room for a frame again ([`crate::gfx`]): posted
/// from a pool thread, so it is handled before any `WM_PAINT` (which comes
/// last in a thread's queue and, with several windows to draw, late).
pub(crate) const WM_NSH_PAINT: u32 = WM_APP + 11;
/// A key down a mounted capture took (`crate::keyboard`): the message the
/// thread's `GetMessage` hook made of `WM_KEYDOWN` so `TranslateMessage`
/// would not make its characters. Handled as the key down it was.
pub(crate) const WM_NSH_KEYDOWN: u32 = WM_APP + 12;
/// A captured `WM_SYSKEYDOWN`, as [`WM_NSH_KEYDOWN`].
pub(crate) const WM_NSH_SYSKEYDOWN: u32 = WM_APP + 13;
/// A press on the frame of an embedded surface's root window (its title
/// bar, its borders), which [`root_proc`] passes on: beyond the surface's
/// view, where its overlays' popups show ([`crate::popup`]).
const WM_NSH_ROOT_PRESS: u32 = WM_APP + 14;
/// The worker published this surface's shader device. No payload crosses the window.
pub(crate) const WM_NSH_SHADER_READY: u32 = WM_APP + 15;

/// How often the ticker asks for the compositor again while nothing
/// composes ([`Ticker`]): frames resume within this once it does.
const COMPOSITION_RETRY: std::time::Duration = std::time::Duration::from_millis(100);

const CLASS: PCWSTR = w!("NshWindow");
const DISPATCH_CLASS: PCWSTR = w!("NshDispatcher");

/// What a window's `GWLP_USERDATA` points to.
struct WindowData {
    /// True once `WM_NCCREATE` stored this `Rc<WindowData>` in `GWLP_USERDATA`
    /// so `CreateWindowExW` failure knows whether `WM_NCDESTROY` owns the ref.
    attached: Cell<bool>,
    modifier_observer: std::cell::OnceCell<crate::WindowModifiers>,
    surface: Weak<Surface>,
    /// Closing it ends the message loop when it is the last one.
    top_level: bool,
    /// Its mouse leave tracking.
    tracking: Cell<crate::chrome::Tracking>,
    /// Buttons held (capture is released when none is).
    buttons: Cell<u8>,
    /// The last mouse press, for double-click counting.
    last_press: Cell<Option<MousePress>>,
    /// A high surrogate waiting for its low half (`WM_CHAR`).
    surrogate: Cell<u16>,
    /// ImmNotifyIME can synchronously send the last composition messages
    /// after the plugin has lost the host's keyboard focus.
    notifying_plugin: Cell<Option<u64>>,
    /// The Alt key combination just handled: its `WM_SYSCHAR` (Alt+Return
    /// makes one) must not reach `DefWindowProc`, which beeps for a menu
    /// mnemonic it cannot find.
    sys_char: Cell<bool>,
    /// What its frame took around its client area when last measured
    /// ([`frame_extents`]): while it has no client area (minimized, or not
    /// placed again yet) its rects say nothing about it, and the system
    /// asks for its track sizes then.
    extents: Cell<Option<(i32, i32, i32, i32)>>,
    /// What its rectangle took beyond its visible edge the last time it was
    /// in the normal mode, and at what DPI ([`normal_margins`]).
    margins: Cell<Option<(crate::window_state::Margins, u32)>>,
    /// Where the window was before it went full screen.
    windowed: Cell<Option<WINDOWPLACEMENT>>,
    /// Its frame's style bits before it went full screen.
    windowed_style: Cell<isize>,
    /// The mode a hidden window was asked for, which it takes when it shows
    /// ([`crate::window_state::set_mode`]): Windows changes a window's mode
    /// by showing it.
    held_mode: Cell<Option<nsh_core::desktop::WindowMode>>,
    /// The placement a hidden window was asked for, applied again once it
    /// shows: Windows can keep a hidden placement's visible borders out of
    /// the rectangle it gives the window.
    held_placement: Cell<Option<nsh_core::desktop::WindowPlacement>>,
    /// The content size (`width`, `height`) a hidden window was asked for via
    /// `WindowRequest::SetContentSize`, applied again on show after any held
    /// placement so a menu bar or frame change that arrived meanwhile cannot
    /// cut into the content area.
    held_content_size: Cell<(Option<nsh_core::Points>, Option<nsh_core::Points>)>,
    /// What it holds of the app's window API ([`crate::shell`]).
    shell: crate::shell::Shell,
    /// The embedding app's root window an embedded surface's window
    /// observes ([`observe_root`]); none for a top-level one.
    root: Cell<Option<HWND>>,
    /// The dialog root a window of the app's own shows
    /// ([`crate::app_window`]); none for the surface's window.
    window: Option<NodeId>,
    /// What the surface's window registered for to follow whether the user
    /// can see it ([`crate::presence`]); none for the app's other windows.
    presence: Cell<Option<crate::presence::Watch>>,
}

thread_local! {
    /// Top-level windows open on this thread.
    static OPEN: Cell<usize> = const { Cell::new(0) };
    /// The dispatcher window of this thread ([`UiThread::invoke`]); 0
    /// until `register_classes` made it. Per thread, not per process: a
    /// closure touches the thread-locals of the thread that owns its
    /// surface, so it must run on that one.
    static DISPATCHER: Cell<isize> = const { Cell::new(0) };
}

pub(crate) fn instance() -> HINSTANCE {
    // SAFETY: the module handle of this executable.
    unsafe { GetModuleHandleW(None) }
        .map(|m| HINSTANCE(m.0))
        .unwrap_or_default()
}

fn register_classes() {
    thread_local! {
        static DONE: Cell<bool> = const { Cell::new(false) };
    }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let hinstance = instance();
    // SAFETY: the class structures are valid for the calls; the window
    // procedures live for the program.
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(window_proc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CLASS,
            hIcon: LoadIconW(Some(hinstance), PCWSTR(1 as _)).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&class);
        let dispatch = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(dispatch_proc),
            hInstance: hinstance,
            lpszClassName: DISPATCH_CLASS,
            ..Default::default()
        };
        RegisterClassExW(&dispatch);
        // A key a mounted capture takes must not become text. The hook
        // sees the key down before the caller's `TranslateMessage` (a
        // thread hook needs no DLL), and the private message it leaves
        // carries the key to the window procedure untranslated.
        if let Err(error) =
            SetWindowsHookExW(WH_GETMESSAGE, Some(get_message), None, GetCurrentThreadId())
        {
            log::warn!(
                target: "nsh::window",
                "the key pretranslation hook was not installed: {error}"
            );
        }
        if let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            DISPATCH_CLASS,
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(hinstance),
            None,
        ) {
            // Closures left by an ended thread whose window had this handle.
            let stale = calls().remove(&(hwnd.0 as isize));
            drop(stale);
            DISPATCHER.with(|d| d.set(hwnd.0 as isize));
        }
    }
}

/// Makes the window of `surface`: a top-level window of `size` points
/// titled `title`, or a child of `parent` filling it. A `transparent`
/// top-level window has no frame and no redirection bitmap: it shows only
/// what its composition draws ([`crate::compose`]).
pub(crate) fn create(
    surface: &Rc<Surface>,
    title: &str,
    size: (i32, i32),
    parent: Option<HWND>,
    transparent: bool,
) -> windows::core::Result<HWND> {
    register_classes();
    let data = Rc::new(WindowData {
        attached: Cell::new(false),
        modifier_observer: Default::default(),
        surface: Rc::downgrade(surface),
        top_level: parent.is_none(),
        tracking: Cell::new(crate::chrome::Tracking::default()),
        buttons: Cell::new(0),
        last_press: Cell::new(None),
        surrogate: Cell::new(0),
        notifying_plugin: Cell::new(None),
        sys_char: Cell::new(false),
        extents: Cell::new(None),
        margins: Cell::new(None),
        windowed: Cell::new(None),
        windowed_style: Cell::new(0),
        held_mode: Cell::new(None),
        held_placement: Cell::new(None),
        held_content_size: Cell::new((None, None)),
        shell: crate::shell::Shell::new(nsh_core::desktop::WindowKind::Normal),
        root: Cell::new(None),
        window: None,
        presence: Cell::new(None),
    });
    let title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
    let (style, ex_style) = match parent {
        // Borderless: a system frame around see-through content would
        // draw a box nothing is in. The taskbar's menu still minimizes it.
        None if transparent => (
            WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX,
            WS_EX_NOREDIRECTIONBITMAP,
        ),
        None => (WS_OVERLAPPEDWINDOW, WINDOW_EX_STYLE(0)),
        Some(HWND_MESSAGE) => (WINDOW_STYLE(0), WINDOW_EX_STYLE(0)),
        Some(_) => (WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS, WINDOW_EX_STYLE(0)),
    };
    let raw = Rc::into_raw(data.clone());
    // SAFETY: the class is registered; `raw` hands one `Rc` ref to the window
    // (`WM_NCCREATE` stores it, `WM_NCDESTROY` releases it).
    let hwnd = match unsafe {
        CreateWindowExW(
            ex_style,
            CLASS,
            PCWSTR(title.as_ptr()),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            size.0,
            size.1,
            parent,
            None,
            Some(instance()),
            Some(raw as *const _),
        )
    } {
        Ok(hwnd) => hwnd,
        Err(err) => {
            if !data.attached.get() {
                // SAFETY: `WM_NCCREATE` did not run, so reclaim our `Rc` ref.
                unsafe { drop(Rc::from_raw(raw)) };
            }
            return Err(err);
        }
    };
    surface.set_hwnd(hwnd);
    if parent == Some(HWND_MESSAGE) {
        return Ok(hwnd);
    }
    if transparent && parent.is_none() {
        // SetWindowPos can synchronously paint through WM_SIZE. Composition
        // must exist before that first frame chooses its swap chain.
        *surface.base.borrow_mut() = Some(crate::compose::Composition::new(hwnd)?);
        surface.own_composition.set(true);
    }
    if let Some(parent) = parent
        && self::data(parent).is_some()
    {
        // A child of an NSH window on this thread (the thread `AppView::new`
        // requires): its first frame is composition's too, because a swap
        // chain made for the HWND itself cannot later show in the host
        // window's composition. A plain Win32 parent's child keeps the
        // HWND swap chain and opaque background.
        match crate::compose::Composition::new(hwnd) {
            Ok(c) => {
                *surface.base.borrow_mut() = Some(c);
                surface.own_composition.set(true);
            }
            Err(err) => log::warn!("window: no composition for a child window: {err}"),
        }
    }
    if let Some(window) = self::data(hwnd) {
        if parent.is_some() {
            window.root.set(observe_root(hwnd));
        }
        window.presence.set(Some(crate::presence::watch(hwnd)));
    }
    if parent.is_none() {
        OPEN.with(|o| o.set(o.get() + 1));
        // Sized in points at the window's own DPI (known once it exists).
        let dpi = dpi(hwnd);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: (size.0 as f32 * dpi as f32 / 96.0).round() as i32,
            bottom: (size.1 as f32 * dpi as f32 / 96.0).round() as i32,
        };
        // SAFETY: plain calls on the window just made.
        unsafe {
            let _ = AdjustWindowRectExForDpi(&mut rect, style, false, ex_style, dpi);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    sync_size(surface, hwnd);
    Ok(hwnd)
}

/// Makes a window of the app's own ([`crate::app_window`]) showing dialog
/// root `id` of `surface`, hidden, of `kind` with `attributes` (resolved:
/// every field set), owned by `owner`; `composed`: its content is shown by
/// a composition of its own, see-through where the app draws nothing (no
/// redirection bitmap). [`crate::app_window`] sizes and places it. It is
/// not counted as one of the app's top-level windows: the surface's window
/// still ends the app.
pub(crate) fn create_app_window(
    surface: &Rc<Surface>,
    id: NodeId,
    kind: nsh_core::desktop::WindowKind,
    attributes: &nsh_core::desktop::WindowAttributes,
    owner: Option<HWND>,
    composed: bool,
) -> windows::core::Result<HWND> {
    register_classes();
    let shell = crate::shell::Shell::new(kind);
    shell.merge(attributes);
    let (style, mut ex) = crate::shell::styles(kind, &shell.attrs(), owner.is_some());
    if composed {
        ex |= WS_EX_NOREDIRECTIONBITMAP.0;
    }
    let data = Rc::new(WindowData {
        attached: Cell::new(false),
        modifier_observer: Default::default(),
        surface: Rc::downgrade(surface),
        top_level: false,
        tracking: Cell::new(crate::chrome::Tracking::default()),
        buttons: Cell::new(0),
        last_press: Cell::new(None),
        surrogate: Cell::new(0),
        notifying_plugin: Cell::new(None),
        sys_char: Cell::new(false),
        extents: Cell::new(None),
        margins: Cell::new(None),
        windowed: Cell::new(None),
        windowed_style: Cell::new(0),
        held_mode: Cell::new(None),
        held_placement: Cell::new(None),
        held_content_size: Cell::new((None, None)),
        shell,
        root: Cell::new(None),
        window: Some(id),
        presence: Cell::new(None),
    });
    let title = attributes.title.clone().unwrap_or_default();
    let title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
    let raw = Rc::into_raw(data.clone());
    // SAFETY: the class is registered; `raw` hands one `Rc` ref to the window
    // (`WM_NCCREATE` stores it, `WM_NCDESTROY` releases it).
    let hwnd = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(ex),
            CLASS,
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE(style),
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            owner,
            None,
            Some(instance()),
            Some(raw as *const _),
        )
    } {
        Ok(hwnd) => hwnd,
        Err(err) => {
            if !data.attached.get() {
                // SAFETY: `WM_NCCREATE` did not run, so reclaim our `Rc` ref.
                unsafe { drop(Rc::from_raw(raw)) };
            }
            return Err(err);
        }
    };
    if ex & WS_EX_LAYERED.0 != 0 {
        crate::shell::opaque_layer(hwnd);
    }
    // Before it first shows, so its taskbar button has the app's icon.
    set_icon(hwnd, surface.icon.borrow().as_deref());
    Ok(hwnd)
}

/// Gives `hwnd` an outer size that makes its client area `content`
/// pixels, whatever its frame (measured, so a hidden title bar's or no
/// frame's client area counts as it is).
pub(crate) fn fit_content(hwnd: HWND, content: (i32, i32)) {
    let (l, t, r, b) = frame_extents(hwnd);
    // SAFETY: a plain call on a live window.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            content.0.max(1) + (l + r).max(0),
            content.1.max(1) + (t + b).max(0),
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
}

/// What `hwnd`'s frame takes around its client area, in pixels: left, top,
/// right, bottom. A minimized window (an icon parked off screen) and one
/// the system has not placed again yet have no client area: their rects
/// say nothing about their frame, which the system asks for all the while
/// (it restores them to the track sizes it gets). What the frame took the
/// last time it could be measured is what it takes.
pub(crate) fn frame_extents(hwnd: HWND) -> (i32, i32, i32, i32) {
    let data = data(hwnd);
    let (mut window, mut client) = (RECT::default(), RECT::default());
    let mut origin = POINT::default();
    // SAFETY: queries with local out values.
    unsafe {
        if GetWindowRect(hwnd, &mut window).is_err()
            || GetClientRect(hwnd, &mut client).is_err()
            || !windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut origin).as_bool()
        {
            return data
                .as_deref()
                .and_then(|d| d.extents.get())
                .unwrap_or((0, 0, 0, 0));
        }
    }
    let collapsed = client.right <= client.left || client.bottom <= client.top;
    if collapsed && let Some(extents) = data.as_deref().and_then(|d| d.extents.get()) {
        return extents;
    }
    let extents = (
        origin.x - window.left,
        origin.y - window.top,
        window.right - (origin.x + client.right),
        window.bottom - (origin.y + client.bottom),
    );
    // A measurement of no client area is not one of the frame.
    if let Some(data) = data
        && !collapsed
    {
        data.extents.set(Some(extents));
    }
    extents
}

/// Ref-counted borrow of a window's [`Shell`](crate::shell::Shell), keeping
/// [`WindowData`] alive even if `WM_NCDESTROY` runs while the caller holds it.
pub(crate) struct ShellRef(Rc<WindowData>);

impl std::ops::Deref for ShellRef {
    type Target = crate::shell::Shell;

    fn deref(&self) -> &Self::Target {
        &self.0.shell
    }
}

/// Ref-counted borrow of a window's mouse-leave [`Tracking`](crate::chrome::Tracking) cell.
pub(crate) struct TrackingRef(Rc<WindowData>);

impl std::ops::Deref for TrackingRef {
    type Target = Cell<crate::chrome::Tracking>;

    fn deref(&self) -> &Self::Target {
        &self.0.tracking
    }
}

/// What `hwnd` holds of the app's window API.
pub(crate) fn shell(hwnd: HWND) -> Option<ShellRef> {
    data(hwnd).map(ShellRef)
}

/// The mode hidden window `hwnd` takes when it shows, if another than the
/// one it is in.
pub(crate) fn held_mode(hwnd: HWND) -> Option<nsh_core::desktop::WindowMode> {
    data(hwnd).and_then(|d| d.held_mode.get())
}

/// Sets (or forgets) the mode `hwnd` takes when it shows.
pub(crate) fn hold_mode(hwnd: HWND, mode: Option<nsh_core::desktop::WindowMode>) {
    if let Some(data) = data(hwnd) {
        data.held_mode.set(mode);
    }
}

/// Sets (or forgets) the placement `hwnd` takes again when it shows.
pub(crate) fn hold_placement(hwnd: HWND, placement: Option<nsh_core::desktop::WindowPlacement>) {
    if let Some(data) = data(hwnd) {
        data.held_placement.set(placement);
    }
}

/// The placement `hwnd` takes again when it shows, if one is held.
pub(crate) fn held_placement(hwnd: HWND) -> Option<nsh_core::desktop::WindowPlacement> {
    data(hwnd).and_then(|d| d.held_placement.get())
}

/// Records requested content-size axes for a hidden window, merging with any
/// axis already held so sequential width/height requests both survive show.
pub(crate) fn hold_content_size(
    hwnd: HWND,
    width: Option<nsh_core::Points>,
    height: Option<nsh_core::Points>,
) {
    if let Some(data) = data(hwnd) {
        let (prev_w, prev_h) = data.held_content_size.get();
        data.held_content_size
            .set((width.or(prev_w), height.or(prev_h)));
    }
}

/// Clears held content-size axes for `hwnd` (`clear_w`, `clear_h`).
pub(crate) fn clear_held_content_size(hwnd: HWND, clear_w: bool, clear_h: bool) {
    if let Some(data) = data(hwnd) {
        let (prev_w, prev_h) = data.held_content_size.get();
        data.held_content_size.set((
            if clear_w { None } else { prev_w },
            if clear_h { None } else { prev_h },
        ));
    }
}

/// Returns the content size currently held for a hidden window, if any.
#[cfg(test)]
pub(crate) fn held_content_size(
    hwnd: HWND,
) -> (Option<nsh_core::Points>, Option<nsh_core::Points>) {
    data(hwnd)
        .map(|d| d.held_content_size.get())
        .unwrap_or((None, None))
}

/// Reports the state of top-level window `hwnd` to its app, after a change
/// no message of the window tells of.
pub(crate) fn report_state(hwnd: HWND) {
    let Some(data) = data(hwnd) else { return };
    let Some(surface) = data.surface.upgrade() else {
        return;
    };
    match data.window {
        None => crate::window_state::report_main(&surface),
        Some(id) => crate::app_window::state_changed(&surface, id),
    }
}

/// The dialog root a window of the app's own shows (`None` for a
/// surface's window).
pub(crate) fn app_window_root(hwnd: HWND) -> Option<NodeId> {
    data(hwnd).and_then(|d| d.window)
}

/// The window's frame style bits before it went full screen, for a window
/// restyled meanwhile ([`crate::shell::apply`]): they are what it gets
/// back.
pub(crate) fn set_windowed_style(hwnd: HWND, style: isize) {
    if let Some(data) = data(hwnd) {
        data.windowed_style.set(style);
    }
}

/// What `hwnd`'s rectangle took beyond its visible edge the last time it
/// was in the normal mode, at `dpi` (the frame scales with the window).
pub(crate) fn normal_margins(hwnd: HWND, dpi: u32) -> Option<crate::window_state::Margins> {
    let ((l, t, r, b), at) = data(hwnd)?.margins.get()?;
    let scale = |v: i32| (v as f32 * dpi as f32 / at as f32).round() as i32;
    Some((scale(l), scale(t), scale(r), scale(b)))
}

/// Keeps what `hwnd`'s rectangle takes beyond its visible edge in the
/// normal mode, at `dpi` ([`normal_margins`]).
pub(crate) fn set_normal_margins(hwnd: HWND, margins: crate::window_state::Margins, dpi: u32) {
    if let Some(data) = data(hwnd) {
        data.margins.set(Some((margins, dpi)));
    }
}

/// The window is in full screen ([`toggle_full_screen`]).
pub(crate) fn is_full_screen(hwnd: HWND) -> bool {
    windowed(hwnd).is_some()
}

/// Where a window in full screen returns to (`None`: it is not in full
/// screen).
pub(crate) fn windowed(hwnd: HWND) -> Option<WINDOWPLACEMENT> {
    let data = data(hwnd)?;
    let placement = data.windowed.take();
    data.windowed.set(placement);
    placement
}

/// Where a window in full screen returns to, from now on.
pub(crate) fn set_windowed(hwnd: HWND, placement: WINDOWPLACEMENT) {
    if let Some(data) = data(hwnd)
        && data.windowed.take().is_some()
    {
        data.windowed.set(Some(placement));
    }
}

/// Takes a top-level window to full screen on its monitor (no frame, over
/// the taskbar), or back to where it was.
pub(crate) fn toggle_full_screen(hwnd: HWND) {
    toggle_full_screen_inner(hwnd);
    full_screen_changed(hwnd);
}

/// Puts a top-level window in full screen or out of it (doing it again
/// changes nothing).
pub(crate) fn set_full_screen(hwnd: HWND, full: bool) {
    if is_full_screen(hwnd) != full {
        toggle_full_screen(hwnd);
    }
}

fn full_screen_changed(hwnd: HWND) {
    let Some(data) = data(hwnd) else { return };
    let Some(surface) = data.surface.upgrade() else {
        return;
    };
    match data.window {
        // Neither the menu bar nor a hidden title bar's area show in full
        // screen.
        None => {
            crate::chrome::full_screen_changed(&surface, hwnd);
            crate::window_state::report_main(&surface);
        }
        Some(id) => {
            crate::chrome::full_screen_changed(&surface, hwnd);
            crate::app_window::state_changed(&surface, id);
        }
    }
}

fn toggle_full_screen_inner(hwnd: HWND) {
    let Some(data) = data(hwnd) else { return };
    if !crate::window_state::top_level(hwnd) {
        return;
    }
    let frame = (WS_OVERLAPPEDWINDOW.0 | WS_POPUP.0) as isize;
    // SAFETY: plain calls on a live window with local structures.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        match data.windowed.take() {
            None => {
                let mut placement = WINDOWPLACEMENT {
                    length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                    ..Default::default()
                };
                let mut info = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                if GetWindowPlacement(hwnd, &mut placement).is_err()
                    || !GetMonitorInfoW(monitor, &mut info).as_bool()
                {
                    return;
                }
                data.windowed.set(Some(placement));
                data.windowed_style.set(style & frame);
                SetWindowLongPtrW(hwnd, GWL_STYLE, (style & !frame) | WS_POPUP.0 as isize);
                let r = info.rcMonitor;
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOP),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
                );
            }
            Some(placement) => {
                // Only the frame's bits come back: the window's own
                // (visible, minimized, disabled) stay as they are now.
                SetWindowLongPtrW(
                    hwnd,
                    GWL_STYLE,
                    (style & !frame) | (data.windowed_style.get() & frame),
                );
                let _ = SetWindowPlacement(hwnd, &placement);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
                );
            }
        }
    }
}

/// Shows a top-level window (without activating it when its attributes
/// say so), in the mode it was asked for while hidden, and keeps it out of
/// the taskbar if it is. A background app's shows without activating, the
/// window that would have the keyboard.
pub(crate) fn show(hwnd: HWND) {
    show_as_it_is(hwnd);
    crate::window_state::enter_held_mode(hwnd);
}

/// [`show`] without the mode held for it, which the caller enters
/// ([`crate::window_state::enter_held_mode`]).
pub(crate) fn show_as_it_is(hwnd: HWND) {
    let activate = shell(hwnd).is_none_or(|s| {
        let a = s.attrs();
        a.activate && a.focusable
    });
    let background = in_background();
    // SAFETY: plain calls on a live window.
    unsafe {
        let _ = ShowWindow(
            hwnd,
            if activate && !background {
                SW_SHOW
            } else {
                SW_SHOWNOACTIVATE
            },
        );
    }
    let content_size = data(hwnd)
        .map(|d| d.held_content_size.replace((None, None)))
        .unwrap_or((None, None));
    let placement = data(hwnd).and_then(|d| d.held_placement.get());
    let mode_locked = placement.is_some_and(|p| p.mode != nsh_core::desktop::WindowMode::Normal);
    if let Some(placement) = placement {
        crate::window_state::set_placement(hwnd, placement);
    }
    if (content_size.0.is_some() || content_size.1.is_some()) && !mode_locked {
        crate::shell::set_content_size(hwnd, content_size.0, content_size.1);
    }
    // SAFETY: a plain call on a live window.
    unsafe {
        let _ = UpdateWindow(hwnd);
    }
    crate::shell::shown(hwnd);
    if activate && (background || crate::notifications::take_front(std::time::Instant::now())) {
        set_foreground(hwnd);
    }
}

// --- Running in the background ------------------------------------------------------------

thread_local! {
    /// The standalone app runs in the background ([`run_in_background`]).
    static BACKGROUND: Cell<bool> = const { Cell::new(false) };
    /// The window that would have the keyboard in a background app.
    static BACKGROUND_KEY: Cell<Option<HWND>> = const { Cell::new(None) };
}

/// The standalone app runs in the background from now on
/// ([`crate::AppOptions::background`], `nsh test`'s apps): its windows show
/// without activating and nothing activates them (no `SetForegroundWindow`,
/// no `SetFocus`, which activates the window it focuses), so the keyboard
/// stays with the app the user works in. The window that would have the
/// keyboard is kept here: the app sees it as focused (its state, its
/// focused field's caret), and the test agent's keys go to it.
pub(crate) fn run_in_background() {
    BACKGROUND.set(true);
}

/// Whether the app runs in the background ([`run_in_background`]).
pub(crate) fn in_background() -> bool {
    BACKGROUND.get()
}

/// Restores the thread-local background mode flag in unit tests.
#[cfg(test)]
pub(crate) fn set_in_background(bg: bool) -> bool {
    BACKGROUND.replace(bg)
}

/// The window last focused by `set_foreground` in background mode, without
/// filtering on `IsWindowVisible` (which returns `false` under non-interactive
/// Windows test sessions even when `WS_VISIBLE` is set).
#[cfg(test)]
pub(crate) fn background_key() -> Option<HWND> {
    BACKGROUND_KEY.get()
}

/// The window with the keyboard: the foreground window, or in a background
/// app the one that would be (none while it is hidden or gone).
pub(crate) fn foreground() -> HWND {
    if !in_background() {
        // SAFETY: a plain query.
        return unsafe { GetForegroundWindow() };
    }
    BACKGROUND_KEY
        .get()
        // SAFETY: plain queries; a handle that is no window answers false.
        .filter(|&h| unsafe { IsWindow(Some(h)).as_bool() && IsWindowVisible(h).as_bool() })
        .unwrap_or_default()
}

/// Brings top-level `hwnd` to the foreground (a press in it, its
/// `focus()`); in a background app it only becomes the window that would
/// have the keyboard: the surface's fields act as in a focused window (as
/// on `WM_SETFOCUS`), and it and the window that had it report their state.
pub(crate) fn set_foreground(hwnd: HWND) {
    if !in_background() {
        // SAFETY: a plain call on a live window.
        let _ = unsafe { SetForegroundWindow(hwnd) };
        return;
    }
    let old = BACKGROUND_KEY.replace(Some(hwnd));
    if old == Some(hwnd) {
        return;
    }
    if let Some(surface) = surface_of(hwnd) {
        let _root = app_window_root(hwnd).and_then(|id| crate::app_window::enter(&surface, id));
        crate::text_input::window_focus(&surface, true);
        crate::keyboard::window_activated(&surface, false);
    }
    for h in old.into_iter().chain([hwnd]) {
        let Some(surface) = surface_of(h) else {
            continue;
        };
        match app_window_root(h) {
            Some(id) => crate::app_window::state_changed(&surface, id),
            None => crate::window_state::report_main(&surface),
        }
    }
    // The window that lost the keyboard hears its blur as on a deactivation
    // (`WM_ACTIVATE`, which a background app never gets): `closeOnBlur`.
    if let Some(old) = old
        && app_window_root(old).is_some()
        && shell(old).is_some_and(|s| s.attrs().close_on_blur)
    {
        // SAFETY: posting to a live window of this thread.
        let _ = unsafe { PostMessageW(Some(old), WM_NSH_BLUR, WPARAM(0), LPARAM(0)) };
    }
}

/// Window `hwnd` hides or goes: in a background app, when it was the
/// window that would have the keyboard, another visible focusable window
/// of `surface` becomes it (falling back to the main window while it
/// shows), as the system gives the keyboard to the next window.
fn lost_key(surface: &Rc<Surface>, hwnd: HWND) {
    if !in_background() || BACKGROUND_KEY.get() != Some(hwnd) {
        return;
    }
    BACKGROUND_KEY.set(None);
    if let Some(next) = crate::app_window::activation_target_except(surface, surface.hwnd(), hwnd) {
        set_foreground(next);
    } else {
        let window = app_window_root(hwnd).unwrap_or(ROOT_ID);
        crate::text_input::window_focus_for(surface, window, false);
    }
}

/// Gives `hwnd` Win32 keyboard focus on a direct pointer press, unless the app
/// runs in background mode or the window is non-focusable.
pub(crate) fn take_keyboard(hwnd: HWND) {
    if hwnd.is_invalid() || in_background() || shell(hwnd).is_some_and(|s| !s.attrs().focusable) {
        return;
    }
    // SAFETY: plain calls on a live window of this thread.
    unsafe {
        if GetFocus() != hwnd {
            let _ = SetFocus(Some(hwnd));
        }
    }
}

/// Pure decision helper for [`reclaim_keyboard`]: true when Win32 focus should
/// be reclaimed to `hwnd` without stealing foreground activation from another
/// app, window, or same-thread sibling control in embedded mode.
fn should_reclaim_keyboard(
    valid_hwnd: bool,
    background: bool,
    focusable: bool,
    already_focused: bool,
    focus_is_invalid: bool,
    in_foreground_window: bool,
    child_has_focus: bool,
) -> bool {
    valid_hwnd
        && !background
        && focusable
        && !already_focused
        && ((focus_is_invalid && in_foreground_window) || child_has_focus)
}

/// Reclaims Win32 keyboard focus back to `hwnd` when focus is currently held by
/// a child HWND (including an out-of-process embedded WebView2 where `GetFocus`
/// on this thread returns `NULL`) inside the same active top-level window,
/// without stealing foreground activation from another window, app, or
/// same-thread sibling control.
pub(crate) fn reclaim_keyboard(hwnd: HWND) {
    let valid_hwnd = !hwnd.is_invalid();
    let background = in_background();
    let focusable = shell(hwnd).is_none_or(|s| s.attrs().focusable);
    if !valid_hwnd || background || !focusable {
        return;
    }
    // SAFETY: plain queries/calls on a live window of this thread.
    unsafe {
        let focus = GetFocus();
        let root = GetAncestor(hwnd, GA_ROOT);
        let foreground = GetForegroundWindow();
        let in_foreground_window = !root.is_invalid() && foreground == root;
        let child_has_focus = !focus.is_invalid() && IsChild(hwnd, focus).as_bool();
        if should_reclaim_keyboard(
            valid_hwnd,
            background,
            focusable,
            focus == hwnd,
            focus.is_invalid(),
            in_foreground_window,
            child_has_focus,
        ) {
            let _ = SetFocus(Some(hwnd));
        }
    }
}

/// True when the executable has an icon of its own (resource 1, which
/// `nsh package` writes on Windows), which the window class shows.
pub(crate) fn has_own_icon() -> bool {
    // SAFETY: a plain lookup of a shared resource icon, never destroyed.
    unsafe { LoadIconW(Some(instance()), PCWSTR(1 as _)) }.is_ok()
}

/// Register a top-level window after installing its startup icon, so a later reset can restore it.
pub(crate) fn set_icon(hwnd: HWND, path: Option<&std::path::Path>) {
    set_startup_icon(hwnd, path);
    crate::window_icons::opened(hwnd);
}

/// Gives the top-level `hwnd` the app's icon from the `.ico` file `path`
/// (the large one at `SM_CXICON`, the small one at `SM_CXSMICON`, at its
/// DPI) when the executable has none of its own. The icons are loaded once
/// per file and size and kept for the process: the windows share them.
fn set_startup_icon(hwnd: HWND, path: Option<&std::path::Path>) {
    thread_local! {
        static LOADED: RefCell<Vec<(std::path::PathBuf, i32, HICON)>> =
            const { RefCell::new(Vec::new()) };
    }
    let Some(path) = path.filter(|_| !has_own_icon()) else {
        return;
    };
    let dpi = dpi(hwnd);
    let load = |metric: SYSTEM_METRICS_INDEX| {
        // SAFETY: a plain query.
        let side = unsafe { windows::Win32::UI::HiDpi::GetSystemMetricsForDpi(metric, dpi) };
        let cached = LOADED.with(|l| {
            l.borrow()
                .iter()
                .find(|(p, s, _)| p == path && *s == side)
                .map(|(_, _, icon)| *icon)
        });
        if cached.is_some() {
            return cached;
        }
        // SAFETY: a NUL-terminated path; the icon is kept for the process.
        let icon = unsafe {
            LoadImageW(
                None,
                &windows::core::HSTRING::from(path.as_os_str()),
                IMAGE_ICON,
                side,
                side,
                LR_LOADFROMFILE,
            )
        };
        match icon {
            Ok(handle) => {
                let icon = HICON(handle.0);
                LOADED.with(|l| l.borrow_mut().push((path.to_owned(), side, icon)));
                Some(icon)
            }
            Err(err) => {
                log::warn!("the app's icon {}: {err}", path.display());
                None
            }
        }
    };
    for (metric, which) in [(SM_CXICON, ICON_BIG), (SM_CXSMICON, ICON_SMALL)] {
        if let Some(icon) = load(metric) {
            // SAFETY: a window of this thread and an icon that outlives it.
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(which as usize)),
                    Some(LPARAM(icon.0 as isize)),
                );
            }
        }
    }
}

/// The window's DPI (96 at 100%).
pub(crate) fn dpi(hwnd: HWND) -> u32 {
    // SAFETY: plain call; 0 for an invalid window.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 96 } else { dpi }
}

/// Tells the surface the window's client size and scale.
pub(crate) fn sync_size_now(surface: &Rc<Surface>, hwnd: HWND) {
    sync_size(surface, hwnd);
}

/// Whether `hwnd`'s live non-empty client pixel size differs from
/// `surface.pixel_size()`, meaning `WM_SIZE` will immediately follow
/// `WM_WINDOWPOSCHANGED` and report `window_state` after `sync_size`.
fn client_size_differs(surface: &Surface, hwnd: HWND) -> bool {
    // `sync_size` takes no size from a minimized window.
    if is_minimized(hwnd) {
        return false;
    }
    let mut rect = RECT::default();
    // SAFETY: plain query with a local out value.
    unsafe { GetClientRect(hwnd, &mut rect) }.is_ok() && {
        let px = (
            (rect.right - rect.left).max(0) as u32,
            (rect.bottom - rect.top).max(0) as u32,
        );
        px != (0, 0) && px != surface.pixel_size()
    }
}

/// Tells the surface the window's client size and scale. A minimized window
/// keeps what it had, for the first frame of the restore to be laid out at:
/// the restore's `WM_SIZE` comes here again before it draws.
fn sync_size(surface: &Rc<Surface>, hwnd: HWND) {
    if is_minimized(hwnd) {
        return;
    }
    // An embedded surface lays out at its placement size, not its
    // window's (the window is sized to the placement's bounds).
    if surface.is_embedded() && hwnd == surface.hwnd() {
        return;
    }
    let mut rect = RECT::default();
    // SAFETY: plain call with a local out value.
    let _ = unsafe { GetClientRect(hwnd, &mut rect) };
    let pixels = (
        (rect.right - rect.left).max(0) as u32,
        (rect.bottom - rect.top).max(0) as u32,
    );
    surface.resized(pixels, dpi(hwnd) as f32 / 96.0);
}

/// Wakes the surface of window `hwnd` (any thread).
pub(crate) fn wake(hwnd: isize) {
    if hwnd != 0 {
        // SAFETY: posting to a window handle is thread-safe; a window that
        // is gone makes the call fail harmlessly.
        let _ = unsafe {
            PostMessageW(
                Some(HWND(hwnd as *mut _)),
                WM_NSH_WAKE,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }
}

/// Wakes a shader device's owning window independently of the engine queue.
/// A sent notification does not use a posted-message slot.
pub(crate) fn wake_shader(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    let hwnd = HWND(hwnd as *mut _);
    // SAFETY: a pointer-free notification to the owning process. A send from
    // the worker returns immediately. An inline no-device completion can enter
    // the window procedure here, so the sent form only arms a one-shot timer.
    unsafe {
        if let Err(error) = PostMessageW(Some(hwnd), WM_NSH_SHADER_READY, WPARAM(0), LPARAM(0))
            && error.code() == windows::Win32::Foundation::ERROR_NOT_ENOUGH_QUOTA.to_hresult()
            && let Err(error) = SendNotifyMessageW(hwnd, WM_NSH_SHADER_READY, WPARAM(1), LPARAM(0))
        {
            log::debug!("shader: cannot notify the window of its device: {error}");
        }
    }
}

/// Fills the window's client area with its background: before the first
/// frame, and as it is resized. Windows composites and animates a window
/// that has not painted yet with its default light surface, which flashes
/// white on a dark appearance; its swap chain does not cover that surface
/// until the first present, nor past the last frame while a resize's is on
/// its way.
pub(crate) fn fill_background(surface: &Surface, hwnd: HWND) {
    // Shown in a host surface's composition, this window's redirection
    // surface is its picture there: filling it would cover the panel.
    if !surface.transparent() && !surface.is_embedded() {
        fill(hwnd, crate::system::window_background(surface));
    }
}

/// Fills the client area of `hwnd` with `color` (opaque), through GDI: what
/// DWM shows of the window where no frame of its swap chain covers it.
pub(crate) fn fill(hwnd: HWND, color: nsh_core::Color) {
    // `Color` is 0xRRGGBBAA; a GDI color is 0x00BBGGRR.
    let color = color.0;
    // SAFETY: a plain GDI call; the brush is freed below.
    let brush = unsafe {
        CreateSolidBrush(COLORREF(
            ((color >> 24) & 0xff) | ((color >> 8) & 0xff00) | ((color & 0xff00) << 8),
        ))
    };
    // SAFETY: GDI calls on a window of this thread; the brush is freed here.
    unsafe {
        let dc = GetDC(Some(hwnd));
        if !dc.is_invalid() {
            let mut rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut rect);
            let _ = FillRect(dc, &rect, brush);
            let _ = ReleaseDC(Some(hwnd), dc);
        }
        let _ = DeleteObject(brush.into());
    }
}

/// Asks for `WM_PAINT`.
pub(crate) fn invalidate(hwnd: HWND) {
    if !hwnd.is_invalid() {
        // SAFETY: a plain call on a window of this thread.
        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
    }
}

/// True when `hwnd` itself is minimized. Its client area is then its icon's:
/// empty under a system frame, but not without one (`WM_NCCALCSIZE` makes the
/// whole window client area), so its size alone does not tell.
pub(crate) fn is_minimized(hwnd: HWND) -> bool {
    // SAFETY: a plain window state query on a handle.
    unsafe { IsIconic(hwnd) }.as_bool()
}

/// True when `hwnd` is visible and neither it nor its root window is minimized.
pub(crate) fn is_paintable(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    // SAFETY: plain window state queries on a handle.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        let check = if root.is_invalid() { hwnd } else { root };
        !IsIconic(check).as_bool()
    }
}

/// True when `hwnd` is a layered window currently passing pointer input
/// through to windows beneath it (`WS_EX_LAYERED | WS_EX_TRANSPARENT`).
pub(crate) fn is_transparent_to_mouse(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    // SAFETY: plain style query on a window handle.
    let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 };
    ex & (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) == (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0)
}

/// A UI thread that runs closures posted from other threads: its
/// message-only dispatcher window. Capture it on the UI thread where the
/// work starts and carry it to wherever the work finishes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct UiThread(isize);

impl UiThread {
    /// The calling thread (its dispatcher made on first use). Never call
    /// it from a worker thread: that would make a dispatcher there.
    pub(crate) fn current() -> UiThread {
        register_classes();
        UiThread(DISPATCHER.with(Cell::get))
    }

    /// Whether the calling thread is this UI thread.
    pub(crate) fn is_current(self) -> bool {
        self.0 != 0 && DISPATCHER.with(Cell::get) == self.0
    }

    /// Runs `f` on that thread (from any thread), in its message loop.
    /// Dropped when it has no dispatcher or the post fails (the thread is
    /// gone).
    pub(crate) fn invoke(self, f: impl FnOnce() + Send + 'static) {
        if self.0 == 0 {
            return;
        }
        let mut calls = calls();
        let queue = calls.entry(self.0).or_default();
        queue.push_back(Box::new(f));
        // One message for each closure, posted under the lock, so the
        // closure of a failed post is the last one.
        // SAFETY: a plain post; it runs no window procedure.
        let posted = unsafe {
            PostMessageW(
                Some(HWND(self.0 as *mut _)),
                WM_NSH_CALL,
                WPARAM(0),
                LPARAM(0),
            )
        };
        let failed = match posted {
            Ok(()) => None,
            Err(_) => queue.pop_back(),
        };
        // Its captures' drops are other code: not under the lock.
        drop(calls);
        drop(failed);
    }
}

type Call = Box<dyn FnOnce() + Send>;

/// The closures waiting for each dispatcher window, first come first run.
static CALLS: LazyLock<Mutex<HashMap<isize, VecDeque<Call>>>> = LazyLock::new(Default::default);

fn calls() -> MutexGuard<'static, HashMap<isize, VecDeque<Call>>> {
    CALLS.lock().unwrap_or_else(PoisonError::into_inner)
}

unsafe extern "system" fn dispatch_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NSH_CALL {
        let call = calls()
            .get_mut(&(hwnd.0 as isize))
            .and_then(VecDeque::pop_front);
        // The lock is released: the closure may invoke others. None waits
        // when the message is another process's.
        if let Some(call) = call {
            call();
        }
        return LRESULT(0);
    }
    // SAFETY: default handling.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Keeps the window out of DWM's composition (cloaked) while its first
/// background is prepared. A window shown without this is composited and
/// animated with its default light client surface before the app paints.
/// A headless app's windows stay so ([`crate::headless`]).
pub(crate) fn set_cloaked(hwnd: HWND, cloaked: bool) {
    let value: i32 = (cloaked || crate::headless::is_enabled()).into();
    // SAFETY: a BOOL-sized attribute value.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            &value as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        )
    };
}

/// Darkens (or not) a top-level window's title bar, and says whether that
/// changed it. A shown window's frame is redrawn when it changes: DWM
/// keeps the caption it painted until the frame changes, while its text
/// and buttons already follow.
pub(crate) fn set_dark_title_bar(hwnd: HWND, dark: bool) -> bool {
    let value: i32 = dark.into();
    let mut current: i32 = 0;
    // SAFETY: BOOL-sized attribute values; plain calls on a live window.
    unsafe {
        let known = DwmGetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &mut current as *mut i32 as *mut _,
            std::mem::size_of::<i32>() as u32,
        )
        .is_ok();
        let set = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &value as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        )
        .is_ok();
        let changed = set && (!known || (current != 0) != dark);
        if changed && known && IsWindowVisible(hwnd).as_bool() {
            frame_changed(hwnd);
        }
        changed
    }
}

/// Has DWM redraw the frame of `hwnd` (`SWP_FRAMECHANGED`).
pub(crate) fn frame_changed(hwnd: HWND) {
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
}

/// Runs the message loop until the last top-level window closes.
pub(crate) fn run_loop() -> i32 {
    let mut msg = MSG::default();
    // SAFETY: the standard message loop.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            // The thread hook does this before `GetMessage` returns; this
            // also covers a hook that could not be installed.
            crate::keyboard::suppress_translation(&mut msg);
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    msg.wParam.0 as i32
}

/// The key event a `WM_KEY*` message (or its untranslated private form
/// [`WM_NSH_KEYDOWN`] / [`WM_NSH_SYSKEYDOWN`]) describes: its virtual key,
/// the scan code and extended bit (`crate::keyboard` makes the physical
/// key of them), the message's previous-key-state bit as an auto-repeat,
/// whether it came as a system (Alt) key, and the message's time.
fn key_event(msg: u32, wparam: WPARAM, lparam: LPARAM) -> KeyEvent {
    let bits = lparam.0 as usize;
    let down = matches!(
        msg,
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_NSH_KEYDOWN | WM_NSH_SYSKEYDOWN
    );
    KeyEvent {
        vk: wparam.0 as u16,
        down,
        repeat: down && (bits >> 30) & 1 == 1,
        modifiers: modifiers(),
        scan: ((bits >> 16) & 0xFF) as u16,
        extended: (bits >> 24) & 1 == 1,
        sys: matches!(msg, WM_SYSKEYDOWN | WM_SYSKEYUP | WM_NSH_SYSKEYDOWN),
        // A `WM_KEY*` message from the queue went through the caller's
        // `TranslateMessage`; its private, captured form did not.
        translated: matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP),
        // SAFETY: a plain query; the message being dispatched is this one.
        time: Some(unsafe { GetMessageTime() } as u32),
    }
}

pub(crate) fn observe_modifiers(hwnd: HWND, observer: crate::WindowModifiers) {
    if let Some(data) = data(hwnd) {
        let _ = data.modifier_observer.set(observer);
    }
}

/// The modifiers held now.
pub(crate) fn modifiers() -> Modifiers {
    // SAFETY: plain state queries.
    let down = |vk: u16| unsafe { GetKeyState(vk as i32) } < 0;
    Modifiers {
        shift: down(VK_SHIFT.0),
        ctrl: down(VK_CONTROL.0),
        alt: down(VK_MENU.0),
        meta: down(VK_LWIN.0) || down(VK_RWIN.0),
    }
}

/// Hints describe the keyboard now, rather than the state of one queued key
/// message (notably AltGr's synthetic Ctrl down followed by right Alt down).
fn observed_modifiers(
    msg: u32,
    key: usize,
    focused: impl Fn() -> bool,
    down: impl Fn(VIRTUAL_KEY) -> bool,
) -> Option<Modifiers> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_RCONTROL, VK_RMENU, VK_RSHIFT,
    };
    match msg {
        WM_ACTIVATE if key & 0xffff == 0 => return Some(Modifiers::default()),
        WM_DESTROY | WM_KILLFOCUS | WM_CANCELMODE | WM_ENTERMENULOOP => {
            return Some(Modifiers::default());
        }
        WM_SHOWWINDOW if key == 0 => return Some(Modifiers::default()),
        WM_SETFOCUS | WM_EXITMENULOOP if focused() => {}
        WM_SETFOCUS => return Some(Modifiers::default()),
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP | WM_NSH_KEYDOWN
        | WM_NSH_SYSKEYDOWN
            if crate::input::is_modifier(key as u16) && focused() => {}
        _ => return None,
    }
    Some(Modifiers {
        ctrl: down(VK_CONTROL) || down(VK_LCONTROL) || down(VK_RCONTROL),
        alt: down(VK_MENU) || down(VK_LMENU) || down(VK_RMENU),
        shift: down(VK_SHIFT) || down(VK_LSHIFT) || down(VK_RSHIFT),
        meta: down(VK_LWIN) || down(VK_RWIN),
    })
}

/// The [`WindowData`] of `hwnd`, when it is one of this thread's windows of
/// [`CLASS`]: callers pass windows they did not make too (the foreground
/// window, which may be another app's), whose `GWLP_USERDATA` is theirs, not a
/// `WindowData`. Returning `None` off the window's creating UI thread is
/// required because `Rc<WindowData>` is `!Send`/`!Sync`.
fn data(hwnd: HWND) -> Option<Rc<WindowData>> {
    use windows::Win32::{
        System::Threading::{GetCurrentProcessId, GetCurrentThreadId},
        UI::WindowsAndMessaging::{GCLP_WNDPROC, GetClassLongPtrW, GetWindowThreadProcessId},
    };
    let mut process = 0;
    // SAFETY: plain queries; an out value for the process id.
    let ours = unsafe {
        let tid = GetWindowThreadProcessId(hwnd, Some(&mut process));
        tid != 0
            && tid == GetCurrentThreadId()
            && process == GetCurrentProcessId()
            && GetClassLongPtrW(hwnd, GCLP_WNDPROC) == window_proc as *const () as usize
    };
    if !ours {
        return None;
    }
    // SAFETY: a window of `CLASS` on this thread: the `Rc<WindowData>` raw
    // pointer was stored by `WM_NCCREATE` and is cleared before `WM_NCDESTROY`
    // drops the window's own ref, so cloning it here is sound.
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WindowData;
        if ptr.is_null() {
            return None;
        }
        Rc::increment_strong_count(ptr);
        Some(Rc::from_raw(ptr))
    }
}

pub(crate) fn notifying_plugin(hwnd: HWND, surface: &Surface) -> Option<impl Drop> {
    if surface.portal.get()?.owner() != hwnd {
        return None;
    }
    struct Restore(Rc<WindowData>, Option<u64>);
    impl Drop for Restore {
        fn drop(&mut self) {
            self.0.notifying_plugin.set(self.1);
        }
    }
    let window = data(hwnd)?;
    let previous = window.notifying_plugin.replace(Some(surface.key()));
    Some(Restore(window, previous))
}

/// The surface of an embedded `AppView` behind `hwnd`: a child window
/// of this thread's own class, showing no window of the app's own, and
/// made composition-shown ([`Surface::own_composition`]) — a plain
/// Win32 parent's `AppView` keeps its HWND swap chain and stays a plain
/// child window. `None` for any other window (a top-level one, a window
/// of the app's own, another app's) and off the window's creating UI
/// thread, where [`data`] cannot answer.
pub(crate) fn embedded_surface(hwnd: HWND) -> Option<Rc<Surface>> {
    let data = data(hwnd)?;
    (!data.top_level && data.window.is_none())
        .then(|| data.surface.upgrade())?
        .filter(|surface| surface.own_composition.get())
}

fn lo(l: isize) -> i32 {
    (l & 0xFFFF) as i16 as i32
}

fn hi(l: isize) -> i32 {
    ((l >> 16) & 0xFFFF) as i16 as i32
}

/// Whether a `WM_WINDOWPOSCHANGED`'s `WINDOWPOS` flags indicate the window's
/// position changed (`SWP_NOMOVE` unset).
pub(crate) fn window_pos_moved(flags: SET_WINDOW_POS_FLAGS) -> bool {
    !flags.contains(SWP_NOMOVE)
}

/// Whether `lparam` of a `WM_WINDOWPOSCHANGED` message carries a `WINDOWPOS`
/// whose position changed (`SWP_NOMOVE` unset).
pub(crate) fn lparam_window_moved(lparam: LPARAM) -> bool {
    // SAFETY: `WM_WINDOWPOSCHANGED`'s `lparam` is either null or points to a
    // valid `WINDOWPOS` for the duration of this message.
    unsafe { (lparam.0 as *const WINDOWPOS).as_ref() }
        .is_some_and(|pos| window_pos_moved(pos.flags))
}

/// Has the embedding app's root window tell `child`, an embedded surface's
/// window, what the app's state follows: `WM_ACTIVATEAPP`,
/// `WM_POWERBROADCAST` (the system woke) and the session's end
/// (`WM_QUERYENDSESSION`, `WM_ENDSESSION`), which only top-level windows
/// get, and [`WM_NSH_ROOT`] when the root is shown, hidden, minimized or
/// restored, which `child`'s own messages do not say.
/// Returns the root it observes (`None` when `child` has none, or the root
/// is another thread's, which cannot be subclassed).
fn observe_root(child: HWND) -> Option<HWND> {
    // SAFETY: plain calls on live windows; the subclass is removed when
    // `child` is destroyed ([`unobserve_root`]) or the root is.
    unsafe {
        let root = GetAncestor(child, GA_ROOT);
        if root.is_invalid() || root == child {
            return None;
        }
        SetWindowSubclass(root, Some(root_proc), child.0 as usize, child.0 as usize)
            .as_bool()
            .then_some(root)
    }
}

/// `child` stops observing `root` ([`observe_root`]).
fn unobserve_root(root: HWND, child: HWND) {
    // SAFETY: removes the subclass `observe_root` installed, if the root
    // still has it.
    unsafe {
        let _ = RemoveWindowSubclass(root, Some(root_proc), child.0 as usize);
    }
}

/// The root window's messages, for the embedded window `child`
/// ([`observe_root`]), after the root's own handling.
unsafe extern "system" fn root_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    child: usize,
) -> LRESULT {
    // SAFETY: the root's own handling, then sends to `child`, which lives
    // until it removes this subclass.
    unsafe {
        let result = DefSubclassProc(hwnd, msg, wparam, lparam);
        let child = HWND(child as *mut _);
        match msg {
            WM_ACTIVATEAPP | WM_POWERBROADCAST => {
                SendMessageW(child, msg, Some(wparam), Some(lparam));
            }
            WM_WINDOWPOSCHANGED => {
                let moved = lparam_window_moved(lparam);
                SendMessageW(child, WM_NSH_ROOT, Some(WPARAM(usize::from(moved))), None);
            }
            WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN | WM_NCLBUTTONDBLCLK => {
                SendMessageW(child, WM_NSH_ROOT_PRESS, None, None);
            }
            // The session may end, unless the root refused it: the
            // embedded app leaves too ([`crate::session`]).
            WM_QUERYENDSESSION if result.0 != 0 => {
                SendMessageW(child, msg, Some(wparam), Some(lparam));
            }
            WM_ENDSESSION => {
                SendMessageW(child, msg, Some(wparam), Some(lparam));
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(root_proc), id);
            }
            _ => {}
        }
        result
    }
}

/// The thread's `WH_GETMESSAGE` hook: sees each message just before the
/// caller's `TranslateMessage`, and takes a captured key down's text away
/// ([`crate::keyboard::suppress_translation`]).
unsafe extern "system" fn get_message(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: for a thread `WH_GETMESSAGE` hook with `nCode >= 0`, `lParam`
    // is the `MSG` about to be returned to the caller.
    if code >= 0
        && let Some(msg) = unsafe { (lparam.0 as *mut MSG).as_mut() }
    {
        crate::keyboard::suppress_translation(msg);
    }
    // SAFETY: the next hook, with the values this one got.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        // SAFETY: `lparam` is the CREATESTRUCTW of this window; its
        // `lpCreateParams` is the `Rc<WindowData>` pointer `create` handed off.
        unsafe {
            let cs = &*(lparam.0 as *const CREATESTRUCTW);
            let ptr = cs.lpCreateParams as *const WindowData;
            if let Some(d) = ptr.as_ref() {
                d.attached.set(true);
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
        }
    }
    let Some(data) = data(hwnd) else {
        // SAFETY: default handling.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };
    if msg == WM_NCDESTROY {
        crate::window_icons::closed(hwnd);
        // SAFETY: clears `GWLP_USERDATA` before releasing the window's own `Rc`
        // ref stored at `WM_NCCREATE`. Any live `Rc<WindowData>` (`ShellRef`,
        // `TrackingRef`, or an outer `window_proc` frame) keeps the allocation
        // alive until it drops.
        unsafe {
            let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *const WindowData;
            if !ptr.is_null() {
                drop(Rc::from_raw(ptr));
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
    }
    let surface = data.surface.upgrade();
    let terminal = surface
        .as_ref()
        .is_some_and(|surface| surface.terminal_active.get().is_some());
    // A window of the app's own hides or goes: in a background app the
    // main window gets the keyboard if this one would have had it.
    if data.window.is_some()
        && (msg == WM_DESTROY || (msg == WM_SHOWWINDOW && wparam.0 == 0))
        && let Some(surface) = &surface
    {
        lost_key(surface, hwnd);
    }
    if let Some(surface) = surface {
        let result = handle(&surface, &data, hwnd, msg, wparam, lparam);
        // Its new scale and size are taken by now: the popups of its overlays
        // ([`crate::popup`]) are placed at them, in its new display's room.
        if matches!(msg, WM_DPICHANGED | WM_DISPLAYCHANGE | WM_SETTINGCHANGE)
            && (data.top_level || data.window.is_some())
        {
            crate::popup::window_moved(&surface);
        }
        if let Some(result) = result {
            return result;
        }
    }
    if msg == WM_DESTROY
        && let Some(root) = data.root.take()
    {
        unobserve_root(root, hwnd);
    }
    if msg == WM_DESTROY
        && let Some(watch) = data.presence.take()
    {
        crate::presence::unwatch(hwnd, watch);
    }
    if msg == WM_DESTROY && data.top_level {
        let left = OPEN.with(|o| {
            o.set(o.get().saturating_sub(1));
            o.get()
        });
        if left == 0 && !terminal {
            // Terminal hosts reuse their UI thread; only a desktop app owns its message loop.
            // SAFETY: plain call.
            unsafe { PostQuitMessage(0) };
        }
    }
    // SAFETY: default handling.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Whether `msg` is the user's pointer over what the window shows: the
/// mouse's moves and leaves, in the client area and over the frame, its
/// buttons and wheels in the client area, and touches and pens. A press on
/// the frame is none: the window is still moved, sized and closed by hand.
///
/// Under `nsh test --target windows` the views hear none of them
/// ([`handle`]): the test agent's pointer is the window's only one, as on
/// macOS and Linux. The agent's input is made at the input module's entry
/// points ([`crate::synth`]), not as messages, so every message here is the
/// user's or the system's own. The system sends them with no motion at all:
/// a `WM_MOUSEMOVE` to the window under the resting pointer when a window
/// above it closes, a `WM_MOUSELEAVE` once another window opens over it.
/// With several apps under test on one desktop, each would move a hover the
/// test made to where the pointer rests, end it, or come between a press's
/// down and up.
fn users_pointer(msg: u32) -> bool {
    matches!(
        msg,
        WM_MOUSEMOVE
            | WM_MOUSELEAVE
            | WM_NCMOUSEMOVE
            | WM_NCMOUSELEAVE
            | WM_LBUTTONDOWN
            | WM_RBUTTONDOWN
            | WM_MBUTTONDOWN
            | WM_XBUTTONDOWN
            | WM_LBUTTONDBLCLK
            | WM_RBUTTONDBLCLK
            | WM_MBUTTONDBLCLK
            | WM_XBUTTONDBLCLK
            | WM_LBUTTONUP
            | WM_RBUTTONUP
            | WM_MBUTTONUP
            | WM_XBUTTONUP
            | WM_MOUSEWHEEL
            | WM_MOUSEHWHEEL
            | WM_POINTERENTER
            | WM_POINTERLEAVE
            | WM_POINTERDOWN
            | WM_POINTERUPDATE
            | WM_POINTERUP
            | WM_POINTERCAPTURECHANGED
    )
}

/// Whether an attached agent's pointer holds a button down
/// ([`crate::synth::agent_holds`]): its press must not be moved or
/// cancelled by the user's mouse in between.
///
/// The user's own press ends that hold and is heard: a hold the agent never
/// let go of must not keep the mouse from the app.
fn agent_holds(msg: u32) -> bool {
    #[cfg(feature = "dev")]
    {
        if !crate::synth::agent_holds() {
            return false;
        }
        let press = matches!(
            msg,
            WM_LBUTTONDOWN
                | WM_RBUTTONDOWN
                | WM_MBUTTONDOWN
                | WM_XBUTTONDOWN
                | WM_LBUTTONDBLCLK
                | WM_RBUTTONDBLCLK
                | WM_MBUTTONDBLCLK
                | WM_XBUTTONDBLCLK
                | WM_POINTERDOWN
        );
        if press {
            crate::synth::release_agent();
        }
        !press
    }
    #[cfg(not(feature = "dev"))]
    {
        let _ = msg;
        false
    }
}

/// Handles `msg` for `surface`; `None` for default handling.
fn handle(
    surface: &Rc<Surface>,
    data: &WindowData,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    // The shaders' device opened, or the GPU views' render thread has
    // events or frames ([`crate::gpu_view::ready`]).
    if msg == WM_NSH_SHADER_READY {
        if wparam.0 == 0 {
            surface.shader_ready();
            crate::gpu_view::ready(surface);
        } else {
            // A sent message can interrupt a call holding a view's state.
            // A one-shot thread timer returns to the ordinary message loop
            // without needing a free slot in the posted-message queue.
            let weak = Rc::downgrade(surface);
            crate::input::after_ms(0, move || {
                if let Some(surface) = weak.upgrade() {
                    surface.shader_ready();
                    crate::gpu_view::ready(&surface);
                }
            });
        }
        return Some(LRESULT(0));
    }
    if users_pointer(msg) && (surface.testing() || agent_holds(msg)) {
        return None;
    }
    if let Some(observer) = data.modifier_observer.get() {
        // SAFETY: read-only queries for a live HWND on its owning thread.
        let state = observed_modifiers(
            msg,
            wparam.0,
            || unsafe { GetFocus() == hwnd && IsWindowVisible(hwnd).as_bool() },
            |vk| unsafe { GetAsyncKeyState(i32::from(vk.0)) < 0 },
        );
        if let Some(state) = state {
            (observer.changed)(state.core());
        }
    }
    // A captured key down, as the thread's hook left it: its characters
    // were never made. Report it and run the key logic as for any other
    // key down; with no characters to swallow, nothing of the queue is
    // touched.
    if matches!(msg, WM_NSH_KEYDOWN | WM_NSH_SYSKEYDOWN) {
        // A window of the app's own handles its input in its own root, as
        // the key arm below does.
        let _root = data
            .window
            .and_then(|id| crate::app_window::enter(surface, id));
        let event = key_event(msg, wparam, lparam);
        let sys = event.sys;
        if crate::input::key(surface, event) {
            return Some(LRESULT(0));
        }
        // The capture rule went away between the hook and this dispatch (a
        // message in between changed the focus): give the key back to the
        // system, with the characters `TranslateMessage` would have made.
        let original = if sys { WM_SYSKEYDOWN } else { WM_KEYDOWN };
        let key = MSG {
            hwnd,
            message: original,
            wParam: wparam,
            lParam: lparam,
            // SAFETY: the time of the message being dispatched.
            time: unsafe { GetMessageTime() as u32 },
            ..Default::default()
        };
        // The app's window API first (Alt+F4's close policy), as for the
        // message it was.
        if let Some(result) = window_api(surface, data, hwnd, original, wparam, lparam) {
            return result;
        }
        // SAFETY: translating the key down the hook took away, then the
        // system's default handling of it.
        unsafe {
            let _ = TranslateMessage(&key);
            return Some(DefWindowProcW(hwnd, original, wparam, lparam));
        }
    }
    // The window's menu bar goes with it, whichever window it is.
    if msg == WM_DESTROY {
        crate::chrome::window_destroyed(surface, hwnd);
    }
    // A window whose overlays may show in popup windows of their own
    // ([`crate::popup`]): they follow it. An embedded surface's window hears
    // its host's root window through `root_proc`.
    if data.top_level || data.window.is_some() || hwnd == surface.hwnd() {
        match msg {
            // The host's root window moved, or a press on its frame.
            WM_NSH_ROOT => {
                crate::popup::window_moved(surface);
                crate::native::window_position_changed(surface, hwnd);
            }
            WM_NSH_ROOT_PRESS => crate::popup::press_beyond(surface, hwnd),
            // It moved, was shown or hidden: they follow it, and their room
            // its display. (A new scale is taken once the message is
            // handled: `window_proc`.)
            WM_WINDOWPOSCHANGED => {
                crate::popup::window_moved(surface);
                if lparam.0 != 0 {
                    // SAFETY: `lparam` is the system's WINDOWPOS for `WM_WINDOWPOSCHANGED`.
                    let pos = unsafe { &*(lparam.0 as *const WINDOWPOS) };
                    if !pos.flags.contains(SWP_NOMOVE) {
                        crate::native::window_position_changed(surface, hwnd);
                    }
                }
            }
            // The user drags or sizes it: the room is told once it settles
            // (a press on its frame closed its overlays already).
            WM_ENTERSIZEMOVE => crate::popup::size_move(surface, true),
            WM_EXITSIZEMOVE => {
                crate::popup::size_move(surface, false);
                crate::popup::window_moved(surface);
            }
            // A press on its frame, switching to another window, or another app
            // taking the foreground: beyond its root view and the popups, as
            // the system's menus close. Top-level windows already receive
            // `WM_ACTIVATE(WA_INACTIVE)` on app switch; `WM_ACTIVATEAPP` is
            // kept only for embedded surfaces whose `root_proc` forwards it.
            WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN | WM_NCLBUTTONDBLCLK => {
                crate::popup::press_beyond(surface, hwnd)
            }
            WM_ACTIVATE
                if (wparam.0 & 0xFFFF) == 0
                    && !crate::popup::is_popup_of_host(surface, hwnd, HWND(lparam.0 as _)) =>
            {
                crate::popup::press_beyond(surface, hwnd)
            }
            WM_ACTIVATEAPP if wparam.0 == 0 && !data.top_level && data.window.is_none() => {
                crate::popup::press_beyond(surface, hwnd)
            }
            // Its popups are owned by it and go with it.
            WM_DESTROY => crate::popup::clear(surface, hwnd),
            _ => {}
        }
    }
    match msg {
        WM_CANCELMODE => {
            crate::popup_menu::cancel_for_owner(hwnd);
            crate::chrome::press_lost(surface, hwnd);
        }
        WM_DESTROY => crate::popup_menu::cancel_for_owner(hwnd),
        WM_ACTIVATE
            if !activation_active(wparam)
                && !crate::popup_menu::is_menu_window(HWND(lparam.0 as _)) =>
        {
            crate::popup_menu::cancel_for_owner(hwnd);
        }
        WM_ACTIVATEAPP if wparam.0 == 0 => crate::popup_menu::cancel(),
        _ => {}
    }
    // What the app's window API asks of a top-level window: its limits,
    // policies and state.
    if (data.top_level || data.window.is_some())
        && let Some(result) = window_api(surface, data, hwnd, msg, wparam, lparam)
    {
        return result;
    }
    // A window of the app's own handles its frame itself; its input is
    // the surface's, in its root view.
    let _root = match data.window {
        Some(id) => match crate::app_window::handle(surface, id, hwnd, msg, wparam, lparam) {
            Some(result) => return result,
            None => crate::app_window::enter(surface, id),
        },
        None => None,
    };
    let scale = match data.window {
        Some(_) => dpi(hwnd) as f32 / 96.0,
        None => surface.scale(),
    };
    let point = |l: LPARAM| (lo(l.0) as f32 / scale, hi(l.0) as f32 / scale);
    // Registered, so not a constant to match on.
    if msg == crate::notifications::taskbar_button_created() {
        if data.top_level {
            crate::notifications::button_created(surface);
        }
        crate::shell::button_created(hwnd);
        return None;
    }
    if data.top_level && msg == crate::tray::taskbar_created() {
        crate::tray::readd(hwnd);
        return None;
    }
    // The session ends (signing out, shutting down, the Restart Manager):
    // the surface's window, or an embedded one's root ([`observe_root`]).
    if data.window.is_none()
        && let Some(result) = crate::session::message(surface, data.top_level, msg, wparam, lparam)
    {
        return Some(LRESULT(result));
    }
    match msg {
        WM_NSH_WAKE => surface.drain(),
        WM_NSH_TICK => surface.tick(),
        // An app-level popup (the host is not a user window) belongs to the
        // focused window of the app's own, where the app is working.
        WM_NSH_MENU => crate::chrome::show_popup(
            surface,
            crate::app_window::focused_hwnd(surface).unwrap_or_else(|| surface.display_hwnd()),
        ),
        crate::tray::WM_NSH_TRAY => {
            crate::tray::message(surface, hwnd, wparam, lparam);
            return Some(LRESULT(0));
        }
        WM_HOTKEY => {
            crate::global_shortcut::pressed(hwnd, wparam);
            return Some(LRESULT(0));
        }
        WM_NCCALCSIZE if data.top_level || data.window.is_some() => {
            return crate::chrome::nc_calc_size(hwnd, wparam, lparam);
        }
        WM_NCHITTEST if surface.is_embedded() => {
            // Shown in a host surface's composition: where the host
            // draws over this surface's view, the pointer is the host's.
            let at = POINT {
                x: lo(lparam.0),
                y: hi(lparam.0),
            };
            if surface.embedded_covered(at) {
                return Some(LRESULT(HTTRANSPARENT as isize));
            }
        }
        WM_NCHITTEST if data.top_level || data.window.is_some() => {
            return crate::chrome::nc_hit_test(surface, hwnd, lparam);
        }
        WM_NCMOUSEMOVE | WM_NCMOUSELEAVE | WM_NCLBUTTONDOWN | WM_NCLBUTTONUP
        | WM_NCLBUTTONDBLCLK | WM_NCRBUTTONDOWN | WM_NCRBUTTONUP | WM_NCRBUTTONDBLCLK => {
            return crate::chrome::nc_mouse(surface, hwnd, msg, wparam, lparam);
        }
        WM_NCACTIVATE if data.top_level || data.window.is_some() => {
            return crate::chrome::nc_activate(surface, hwnd, wparam, lparam);
        }
        WM_NCPAINT if data.top_level => {
            // SAFETY: default handling, then the dark menu bar's line.
            let r = unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            crate::chrome::paint_menu_bar_line(surface, hwnd);
            return Some(r);
        }
        // `WM_UAHDRAWMENU`, `WM_UAHDRAWMENUITEM`: the menu bar.
        0x0091 | 0x0092 => return crate::chrome::draw_menu_bar(surface, hwnd, msg, lparam),
        WM_COMMAND if (wparam.0 >> 16) & 0xFFFF == 0 && lparam.0 == 0 => {
            crate::chrome::menu_command(surface, hwnd, (wparam.0 & 0xFFFF) as u16);
            return Some(LRESULT(0));
        }
        WM_NSH_PAINT => {
            // Drawn now: a pending `WM_PAINT` of the window would only draw
            // the same frame again.
            // SAFETY: a plain call on this window.
            let _ = unsafe { ValidateRect(Some(hwnd), None) };
            if surface.paintable() {
                surface.paint();
            }
            return Some(LRESULT(0));
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: paired Begin / EndPaint on this window.
            unsafe { BeginPaint(hwnd, &mut ps) };
            if is_paintable(hwnd) {
                surface.paint();
            }
            // SAFETY: as above.
            let _ = unsafe { EndPaint(hwnd, &ps) };
            // Handled: `DefWindowProcW` would validate the window again and
            // drop an invalidation made while the frame was drawn, leaving
            // `invalid` set and no `WM_PAINT` to come (#1594).
            return Some(LRESULT(0));
        }
        WM_ERASEBKGND => return Some(LRESULT(1)),
        WM_SIZE if surface.terminal_active.get().is_none() => {
            // Any held title-bar drag press or uncaptured mouse button cannot
            // survive a maximize/restore or external resize; clear them so
            // subsequent clicks never stall behind stale state.
            crate::chrome::press_lost(surface, hwnd);
            clear_uncaptured_buttons(surface, hwnd, data);
            let minimized = wparam.0 == SIZE_MINIMIZED as usize;
            // SAFETY: querying the foreground window does not retain its handle.
            surface.activation_changed(!minimized && unsafe { GetForegroundWindow() } == hwnd);
            let paintable = !minimized && is_paintable(hwnd);
            if paintable {
                fill_background(surface, hwnd);
            }
            sync_size(surface, hwnd);
            if data.top_level && data.window.is_none() {
                crate::window_state::report_main(surface);
            }
            // The frame's material follows the zoom state.
            crate::shell::zoom_changed(hwnd);
            if minimized {
                surface.release_surface();
                surface.visibility_changed();
            } else if paintable {
                // Drawn now, so that the window never shows stretched or
                // stale pixels while it is resized or restored from minimize.
                surface.paint();
                surface.visibility_changed();
            }
        }
        WM_DPICHANGED if surface.terminal_active.get().is_none() => {
            // Refresh cached display scales before `SetWindowPos` emits
            // synchronous `WM_WINDOWPOSCHANGED` bounds reports, without
            // reporting the pre-resize rectangle at the new scale first.
            crate::window_state::refresh_displays(surface);
            // In full screen it keeps covering its monitor.
            if !is_full_screen(hwnd) && !crate::window_state::placing(hwnd) {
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
            sync_size(surface, hwnd);
            crate::chrome::dpi_changed(surface, hwnd);
            crate::tray::refresh(hwnd);
            crate::window_icons::dpi_changed(hwnd);
            crate::native::dpi_changed(surface, hwnd);
            // Re-sync main window state after the resize and chrome DPI update.
            crate::window_state::report_main(surface);
        }
        WM_MOUSEMOVE => {
            if from_touch() {
                return Some(LRESULT(0));
            }
            if crate::chrome::press_moved(surface, hwnd, lparam) {
                return Some(LRESULT(0));
            }
            crate::chrome::client_mouse_moved(surface, hwnd);
            let content = crate::chrome::client_point_is_content(hwnd, lparam);
            let event = match crate::chrome::track(surface, hwnd, Mouse::ClientMove { content }) {
                Heard::Here => {
                    let (x, y) = point(lparam);
                    mouse_event(PointerKind::Move, x, y, 0, held_buttons(wparam), 1, surface)
                }
                Heard::Left => mouse_event(PointerKind::Leave, -1.0, -1.0, 0, 0, 0, surface),
                Heard::Nothing => return None,
            };
            crate::input::pointer(surface, event);
        }
        WM_MOUSELEAVE => {
            crate::chrome::track(surface, hwnd, Mouse::ClientLeave);
            // Left for one of its overlays' popups ([`crate::popup`]):
            // the leave may come after the popup's first move, so the popup
            // tells the views where the pointer is again.
            crate::popup::pointer_left_for_popup(surface, hwnd);
        }
        WM_TIMER if crate::chrome::recheck_timer(surface, hwnd, wparam.0) => {
            return Some(LRESULT(0));
        }
        WM_TIMER if wparam.0 == crate::surface::RETRY_TIMER => {
            surface.retry_timer_fired();
            return Some(LRESULT(0));
        }
        WM_PARENTNOTIFY
            if !surface.testing()
                && matches!(
                    wparam.0 as u32 & 0xffff,
                    WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
                ) =>
        {
            // Windows notifies each ancestor in its own client pixels.
            // Leave the original click to the child.
            let at = POINT {
                x: lo(lparam.0),
                y: hi(lparam.0),
            };
            if let Some(id) = crate::native::component_at(surface, hwnd, at)
                && !agent_holds(wparam.0 as u32 & 0xffff)
            {
                let (x, y) = point(lparam);
                crate::input::press_on_native(surface, id, x, y);
            }
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_LBUTTONDBLCLK
        | WM_RBUTTONDBLCLK | WM_MBUTTONDBLCLK | WM_XBUTTONDBLCLK => {
            if from_touch() {
                return Some(LRESULT(0));
            }
            // A click on the performance monitor's panel is the monitor's.
            if msg == WM_LBUTTONDOWN && data.buttons.get() == 0 {
                let (x, y) = point(lparam);
                if surface.press_fps_panel(data.window, x, y) {
                    return Some(LRESULT(0));
                }
            }
            let button = button_of(msg, wparam);
            if data.buttons.get() == 0 {
                // Receiving a client button press proves no modal size/move
                // loop or title-bar drag press is active; clear any stale
                // state so the release is never swallowed.
                data.shell.sizing.set(false);
                crate::chrome::press_lost(surface, hwnd);
                // SAFETY: plain call on this window.
                unsafe { SetCapture(hwnd) };
            }
            data.buttons.set(data.buttons.get() | (1 << button));
            let clicks = count_clicks(data, button, lparam);
            let (x, y) = point(lparam);
            // The window takes the keyboard when clicked (an embedded
            // child window does not get it by itself), unless a web view
            // is clicked (it takes the keyboard itself) or the window is
            // not focusable: `SetFocus` would activate it, which its
            // `WM_MOUSEACTIVATE` answer refused, and take the keyboard
            // from the window that has it, as a submenu would from its
            // menu.
            if !crate::input::raw_at(surface, x, y) {
                take_keyboard(hwnd);
            }
            let held = held_buttons(wparam);
            crate::input::pointer(
                surface,
                mouse_event(PointerKind::Down, x, y, button, held, clicks, surface),
            );
            return Some(LRESULT(0));
        }
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => {
            if from_touch() {
                return Some(LRESULT(0));
            }
            if msg == WM_LBUTTONUP && surface.release_fps_panel() {
                return Some(LRESULT(0));
            }
            let button = button_of(msg, wparam);
            if msg == WM_LBUTTONUP && crate::chrome::press_released(surface, hwnd, point(lparam)) {
                return Some(LRESULT(0));
            }
            data.buttons.set(data.buttons.get() & !(1 << button));
            if data.buttons.get() == 0 {
                // SAFETY: plain call.
                let _ = unsafe { ReleaseCapture() };
            }
            let (x, y) = point(lparam);
            let held = held_buttons(wparam);
            crate::input::pointer(
                surface,
                mouse_event(PointerKind::Up, x, y, button, held, 1, surface),
            );
            // X buttons must return TRUE.
            return Some(LRESULT(1));
        }
        WM_CAPTURECHANGED => {
            crate::chrome::press_cancelled(surface, hwnd);
            if data.buttons.replace(0) != 0 {
                crate::input::pointer(
                    surface,
                    mouse_event(PointerKind::Cancel, -1.0, -1.0, 0, 0, 0, surface),
                );
            }
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let mut p = POINT {
                x: lo(lparam.0),
                y: hi(lparam.0),
            };
            // SAFETY: plain call; wheel positions are in screen pixels.
            let _ = unsafe { ScreenToClient(hwnd, &mut p) };
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32;
            // One notch (120) scrolls `lines_per_notch()` lines vertically or
            // `chars_per_notch()` characters horizontally, each 16 points (3 by
            // default); deltas that are not whole notches come from precision
            // touchpads and high-resolution wheels.
            let precise = (delta as i32) % 120 != 0;
            let (dx, dy) = if msg == WM_MOUSEHWHEEL {
                (delta / 120.0 * chars_per_notch() * 16.0, 0.0)
            } else {
                (0.0, -(delta / 120.0 * lines_per_notch() * 16.0))
            };
            crate::input::wheel(
                surface,
                WheelEvent {
                    x: p.x as f32 / scale,
                    y: p.y as f32 / scale,
                    dx,
                    dy,
                    precise,
                    modifiers: modifiers(),
                    // Notches are timed by their messages: those posted
                    // while the thread was busy arrive together.
                    time: if precise {
                        surface.clock()
                    } else {
                        // SAFETY: a plain query.
                        let posted = unsafe { GetMessageTime() } as u32;
                        surface.event_time(Some(posted)) / 1000.0
                    },
                },
            );
            return Some(LRESULT(0));
        }
        WM_POINTERENTER
        | WM_POINTERLEAVE
        | WM_POINTERDOWN
        | WM_POINTERUPDATE
        | WM_POINTERUP
        | WM_POINTERCAPTURECHANGED => {
            return touch_or_pen(surface, hwnd, scale, msg, wparam, None);
        }
        WM_SETCURSOR if lo(lparam.0) == HTCLIENT as i32 => {
            update_cursor(surface, hwnd, scale);
            return Some(LRESULT(1));
        }
        // The Menu key's or Shift+F10's own request (no pointer: -1) after
        // the key opened NSH's menu: answered here, as `DefWindowProc` would
        // pass it on to the parent window of an embedded surface.
        WM_CONTEXTMENU if lparam.0 == -1 && crate::input::keyboard_context_menu_opened(surface) => {
            return Some(LRESULT(0));
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            let event = key_event(msg, wparam, lparam);
            let handled = crate::input::key(surface, event);
            if msg == WM_SYSKEYDOWN {
                data.sys_char.set(handled);
            }
            if handled {
                return Some(LRESULT(0));
            }
            // Alt+F4 and the system menu keep working.
        }
        WM_SYSCHAR if data.sys_char.replace(false) => return Some(LRESULT(0)),
        WM_CHAR => {
            let unit = wparam.0 as u16;
            if (0xD800..0xDC00).contains(&unit) {
                data.surrogate.set(unit);
                return Some(LRESULT(0));
            }
            let text = if (0xDC00..0xE000).contains(&unit) {
                String::from_utf16_lossy(&[data.surrogate.replace(0), unit])
            } else {
                String::from_utf16_lossy(&[unit])
            };
            if let Some(child) = data.notifying_plugin.get().and_then(Surface::by_key) {
                // The normal focus fence would hold the IME result until
                // after the old editor has gone.
                crate::text_input::char_input_now(&child, &text);
            } else if !crate::system::char_input(surface, &text) {
                let plugin = crate::keyboard::focused_plugin(surface, surface.input_root().id());
                crate::text_input::char_input(plugin.as_ref().unwrap_or(surface), &text);
            }
            return Some(LRESULT(0));
        }
        WM_IME_SETCONTEXT
        | WM_IME_STARTCOMPOSITION
        | WM_IME_COMPOSITION
        | WM_IME_ENDCOMPOSITION
        | WM_IME_NOTIFY
        | WM_IME_REQUEST => {
            if let Some(child) = data.notifying_plugin.get().and_then(Surface::by_key) {
                return crate::text_input::ime(&child, hwnd, msg, wparam, lparam);
            }
            if let Some(handled) = crate::system::ime(surface, hwnd, msg, wparam, lparam) {
                return handled;
            }
            let plugin = crate::keyboard::focused_plugin(surface, surface.input_root().id());
            return crate::text_input::ime(
                plugin.as_ref().unwrap_or(surface),
                hwnd,
                msg,
                wparam,
                lparam,
            );
        }
        WM_ACTIVATE => surface.activation_changed(activation_active(wparam)),
        WM_SETFOCUS if surface.terminal_active.get().is_none() => {
            crate::text_input::window_focus(surface, true);
            let prev = HWND(wparam.0 as *mut _);
            // SAFETY: plain query on windows of this thread.
            let from_child = !prev.is_invalid() && unsafe { IsChild(hwnd, prev).as_bool() };
            crate::keyboard::window_activated(surface, from_child);
            if let Some(child) = crate::keyboard::focused_plugin(surface, surface.input_root().id())
            {
                crate::text_input::window_focus(&child, true);
                crate::keyboard::window_activated(&child, from_child);
            }
        }
        WM_KILLFOCUS if surface.terminal_active.get().is_none() => {
            crate::text_input::window_focus(surface, false);
            if let Some(child) = crate::keyboard::focused_plugin(surface, surface.input_root().id())
            {
                crate::text_input::window_focus(&child, false);
            }
        }
        WM_GETOBJECT => return crate::access::get_object(surface, ROOT_ID, hwnd, wparam, lparam),
        // `WM_TIMECHANGE`: the time zone changed (`localeSettings()`).
        WM_SETTINGCHANGE
        | WM_THEMECHANGED
        | WM_SYSCOLORCHANGE
        | WM_DWMCOLORIZATIONCOLORCHANGED
        | WM_TIMECHANGE => {
            crate::system::settings_changed(surface);
            // The taskbar moved, the work area changed, or wheel scroll
            // settings changed (`SPI_SETWHEELSCROLLLINES` / `SPI_SETWHEELSCROLLCHARS`).
            if msg == WM_SETTINGCHANGE {
                clear_wheel_settings();
                // Its own, turned from the user's I-beam.
                crate::cursor::scheme_changed();
                crate::window_state::displays_changed(surface);
            }
        }
        WM_ACTIVATEAPP => {
            crate::system::app_activated(surface, wparam.0 != 0);
        }
        // Shown, hidden, minimized or restored (after `WS_VISIBLE` / `WS_MINIMIZE`
        // have been committed, before default handling sends `WM_SIZE`). Only
        // defer reporting to `WM_SIZE` when the live non-empty client size
        // actually changed so same-size `SetWindowPos` show/hide calls still
        // report `window_state`.
        WM_WINDOWPOSCHANGED => {
            if !surface.testing() && !is_paintable(hwnd) {
                crate::input::window_hidden(surface, data.window.unwrap_or(ROOT_ID));
            }
            if data.top_level && !client_size_differs(surface, hwnd) {
                crate::window_state::report_main(surface);
            }
            crate::system::lifecycle_changed(surface);
            crate::box_none::shown_or_hidden(hwnd);
            if lparam_window_moved(lparam) {
                crate::native::window_moved(surface, hwnd);
            }
        }
        // An embedded surface's: its root window's ([`observe_root`]).
        WM_NSH_ROOT => {
            crate::system::lifecycle_changed(surface);
            if wparam.0 != 0 {
                crate::native::window_moved(surface, hwnd);
            }
        }
        // The system woke from sleep (`wakeCount()`): top-level windows
        // hear it, an embedded surface's from its root ([`observe_root`]);
        // the app's other windows ([`crate::app_window`]) show the same
        // surface, which counts it once, from its own window. Every resume
        // sends `PBT_APMRESUMEAUTOMATIC`; one the user woke sends
        // `PBT_APMRESUMESUSPEND` after it too, which is not counted.
        WM_POWERBROADCAST
            if data.window.is_none() && wparam.0 == PBT_APMRESUMEAUTOMATIC as usize =>
        {
            crate::system::woke(surface);
        }
        // The display turned off or on (the surface's window registered
        // for it: [`crate::presence`]).
        WM_POWERBROADCAST
            if data.window.is_none() && wparam.0 == PBT_POWERSETTINGCHANGE as usize =>
        {
            crate::presence::power_setting_changed(surface, lparam);
        }
        // The session was locked, unlocked, switched away from or back to.
        WM_WTSSESSION_CHANGE if data.window.is_none() => {
            crate::presence::session_changed(surface, wparam.0 as u32);
        }
        WM_DESTROY => {
            surface.activation_changed(false);
            crate::box_none::forget(hwnd);
            crate::window_close::destroyed(surface);
            crate::tray::destroyed(hwnd);
            crate::global_shortcut::destroyed(hwnd);
            surface.stop();
            crate::text_input::destroyed(surface);
            surface.set_hwnd(HWND::default());
        }
        _ => {}
    }
    None
}

/// The messages of a top-level window (the surface's or one of the app's
/// own) that the app's window API answers: `Some(result)` when handled
/// here (`Some(None)`: the system's default handling), `None` for the
/// window's other handling.
fn window_api(
    surface: &Rc<Surface>,
    data: &WindowData,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<Option<LRESULT>> {
    let shell = &data.shell;
    let main = data.window.is_none();
    match msg {
        WM_GETMINMAXINFO => {
            // SAFETY: `lparam` is the window's MINMAXINFO.
            let info = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
            let attrs = shell.attrs();
            let scale = dpi(hwnd) as f32 / 96.0;
            let (l, t, r, b) = frame_extents(hwnd);
            let (min, max) = crate::shell::track_sizes(&attrs, scale, (l + r, t + b));
            match min {
                Some((x, y)) => info.ptMinTrackSize = POINT { x, y },
                // The main window stays big enough to show something.
                None if main => {
                    info.ptMinTrackSize = POINT {
                        x: (200.0 * scale) as i32,
                        y: (150.0 * scale) as i32,
                    }
                }
                None => {}
            }
            if let Some((x, y)) = max {
                info.ptMaxTrackSize = POINT { x, y };
            }
            Some(Some(LRESULT(0)))
        }
        WM_WINDOWPOSCHANGING => {
            // SAFETY: `lparam` is the system's proposed WINDOWPOS for this window.
            let pos = unsafe { &mut *(lparam.0 as *mut WINDOWPOS) };
            crate::chrome::fit_maximized_frame(hwnd, pos);
            let id = data.window.filter(|_| shell.attrs().custom_caption())?;
            // It holds the frame to the window's limits (`WM_GETMINMAXINFO`),
            // which is the one to prepare.
            // SAFETY: the default handling of this message.
            let result = unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            // SAFETY: as above; the call left the WINDOWPOS in place.
            let pos = unsafe { &*(lparam.0 as *const WINDOWPOS) };
            crate::app_window::prepare_maximized(surface, id, pos);
            Some(Some(result))
        }
        WM_SIZING => {
            let attrs = shell.attrs();
            // SAFETY: `lparam` is the drag's RECT, which the handler may change.
            let rect = unsafe { &mut *(lparam.0 as *mut RECT) };
            let result = attrs.aspect_ratio.map(|ratio| {
                let scale = dpi(hwnd) as f32 / 96.0;
                let (l, t, r, b) = frame_extents(hwnd);
                let extra = (l + r, t + b);
                let limits = crate::shell::track_sizes(&attrs, scale, extra);
                let (left, top, right, bottom) = crate::shell::aspect_sizing(
                    (rect.left, rect.top, rect.right, rect.bottom),
                    wparam.0 as u32,
                    ratio,
                    extra,
                    limits,
                );
                *rect = RECT {
                    left,
                    top,
                    right,
                    bottom,
                };
                Some(LRESULT(1))
            });
            if attrs.custom_caption()
                && let Some(id) = data.window
            {
                crate::app_window::prepare_resize(surface, id, *rect, attrs.frameless());
            }
            result
        }
        WM_SYSCOMMAND => {
            let command = (wparam.0 & 0xFFF0) as u32;
            let attrs = shell.attrs();
            if !crate::shell::command_allowed(command, &attrs) {
                return Some(Some(LRESULT(0)));
            }
            if command == SC_CLOSE && shell.close_command.get().is_none() {
                shell.close_command.set(Some(sys_close(hwnd, lparam)));
            }
            None
        }
        WM_SYSKEYDOWN if wparam.0 == 0x73 => {
            // Alt+F4: the `WM_CLOSE` it makes says so.
            shell.close_key.set(true);
            None
        }
        WM_SYSKEYUP | WM_KEYUP => {
            shell.close_key.set(false);
            None
        }
        WM_MOUSEACTIVATE if !shell.attrs().focusable => Some(Some(LRESULT(MA_NOACTIVATE as isize))),
        WM_ENTERSIZEMOVE => {
            shell.sizing.set(true);
            None
        }
        WM_EXITSIZEMOVE => {
            shell.sizing.set(false);
            crate::chrome::press_lost(surface, hwnd);
            clear_uncaptured_buttons(surface, hwnd, data);
            crate::chrome::hold_ended(hwnd);
            if data.window.is_none() {
                sync_size(surface, hwnd);
            }
            match data.window {
                Some(id) => crate::app_window::state_changed(surface, id),
                None => crate::window_state::report_main(surface),
            }
            None
        }
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) != 0;
            if !active {
                // The press on a drag region it held will see no release.
                crate::chrome::press_lost(surface, hwnd);
                crate::input::window_deactivated(
                    surface,
                    data.window.unwrap_or(ROOT_ID),
                    hwnd,
                    HWND(lparam.0 as _),
                );
            }
            match data.window {
                Some(id) => {
                    crate::app_window::state_changed(surface, id);
                    if !active && shell.attrs().close_on_blur {
                        // Read once the activation settled: the window
                        // activated may be one of its own.
                        // SAFETY: posting to this live window.
                        let _ =
                            unsafe { PostMessageW(Some(hwnd), WM_NSH_BLUR, WPARAM(0), LPARAM(0)) };
                    }
                }
                None => crate::window_state::report_main(surface),
            }
            None
        }
        WM_WINDOWPOSCHANGED => {
            if let Some(id) = data.window {
                if !surface.testing() && !is_paintable(hwnd) {
                    crate::input::window_hidden(surface, id);
                }
                crate::app_window::state_changed(surface, id);
                // Shown, hidden, minimized or restored: the app's state
                // follows its own windows (the host never shows).
                crate::system::lifecycle_changed(surface);
                crate::box_none::shown_or_hidden(hwnd);
            }
            None
        }
        WM_DISPLAYCHANGE => {
            crate::text::invalidate_rendering_params();
            crate::window_state::displays_changed(surface);
            surface.invalidate();
            None
        }
        WM_CLOSE => {
            let reason = shell.take_close_reason();
            match data.window {
                Some(id) => crate::app_window::close_press(surface, id, reason),
                None => crate::window_close::close_press(surface, reason),
            }
            Some(Some(LRESULT(0)))
        }
        WM_NSH_CLOSE => {
            match data.window {
                Some(id) => crate::app_window::closed(
                    surface,
                    id,
                    nsh_core::desktop::WindowCloseCause::ClosePress,
                ),
                // SAFETY: the surface's own window, on its thread.
                None => {
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
            }
            Some(Some(LRESULT(0)))
        }
        WM_NSH_CLOSE_HANDLED if main => {
            crate::window_close::handled(surface, wparam.0);
            Some(Some(LRESULT(0)))
        }
        WM_TIMER if main && crate::window_close::timed_out(surface, wparam.0) => {
            Some(Some(LRESULT(0)))
        }
        _ => None,
    }
}

/// Where the `SC_CLOSE` with `lparam` (the pointer, in screen pixels, or
/// 0 from the keyboard) came from.
fn sys_close(hwnd: HWND, lparam: LPARAM) -> crate::shell::SysClose {
    use crate::shell::SysClose;
    if lparam.0 == 0 || lparam.0 == -1 {
        return SysClose::Menu;
    }
    let p = POINT {
        x: lo(lparam.0),
        y: hi(lparam.0),
    };
    let mut rect = RECT::default();
    // SAFETY: plain queries on a live window.
    unsafe {
        if GetWindowRect(hwnd, &mut rect).is_err()
            || p.x < rect.left
            || p.x >= rect.right
            || p.y < rect.top
            || p.y >= rect.bottom
        {
            return SysClose::Elsewhere;
        }
        let code = SendMessageW(hwnd, WM_NCHITTEST, None, Some(lparam)).0 as u32;
        if code == HTCLOSE {
            SysClose::Button
        } else {
            SysClose::Menu
        }
    }
}

/// Decoded Win32 `WM_POINTER*` action for touch or pen input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PointerStep {
    kind: PointerKind,
    button: u8,
    buttons: u8,
    touch: bool,
    pen: bool,
    clear_sample: bool,
}

/// The `POINTER_FLAG_*BUTTON` bits held in `flags`, numbered as
/// [`PointerEvent::buttons`] numbers them (bit 0 left through bit 4 forward).
fn pointer_buttons(flags: u32) -> u8 {
    // POINTER_FLAG_FIRSTBUTTON..FIFTHBUTTON.
    const BUTTON_FLAGS: [u32; 5] = [0x10, 0x20, 0x40, 0x80, 0x100];
    (0..5)
        .filter(|&b| flags & BUTTON_FLAGS[b] != 0)
        .fold(0u8, |held, b| held | (1 << b))
}

/// Maps `POINTER_BUTTON_CHANGE_TYPE` (`1..=10`) to `(button_index, is_down)`.
fn pointer_button_change(change: i32) -> Option<(u8, bool)> {
    match change {
        // POINTER_CHANGE_FIRSTBUTTON_DOWN..FIFTHBUTTON_UP.
        1 => Some((0, true)),
        2 => Some((0, false)),
        3 => Some((1, true)),
        4 => Some((1, false)),
        5 => Some((2, true)),
        6 => Some((2, false)),
        7 => Some((3, true)),
        8 => Some((3, false)),
        9 => Some((4, true)),
        10 => Some((4, false)),
        _ => None,
    }
}

fn first_button(buttons: u8) -> u8 {
    (0..5u8).find(|&b| buttons & (1 << b) != 0).unwrap_or(0)
}

/// Decodes a `WM_POINTER*` message's Win32 pointer type, flags, button change
/// and pen barrel state into a [`PointerStep`], or `None` to leave it to
/// `DefWindowProcW` (`PT_MOUSE`, touch hover enter/leave, unknown types).
fn pointer_step(
    msg: u32,
    pointer_type: u32,
    flags: u32,
    button_change: i32,
    barrel: bool,
) -> Option<PointerStep> {
    // POINTER_INPUT_TYPE: PT_TOUCH (2), PT_PEN (3).
    const PT_TOUCH: u32 = 2;
    const PT_PEN: u32 = 3;
    // POINTER_FLAGS: INRANGE, INCONTACT, CANCELED.
    const INRANGE: u32 = 0x0000_0002;
    const INCONTACT: u32 = 0x0000_0004;
    const CANCELED: u32 = 0x0000_8000;

    if pointer_type != PT_TOUCH && pointer_type != PT_PEN {
        return None;
    }
    if pointer_type == PT_TOUCH {
        return match msg {
            WM_POINTERDOWN => Some(PointerStep {
                kind: PointerKind::Down,
                button: 0,
                buttons: 0,
                touch: true,
                pen: false,
                clear_sample: false,
            }),
            WM_POINTERUPDATE => Some(PointerStep {
                kind: PointerKind::Move,
                button: 0,
                buttons: 0,
                touch: true,
                pen: false,
                clear_sample: false,
            }),
            WM_POINTERUP => Some(PointerStep {
                kind: if flags & CANCELED != 0 {
                    PointerKind::Cancel
                } else {
                    PointerKind::Up
                },
                button: 0,
                buttons: 0,
                touch: true,
                pen: false,
                clear_sample: true,
            }),
            WM_POINTERCAPTURECHANGED => Some(PointerStep {
                kind: PointerKind::Cancel,
                button: 0,
                buttons: 0,
                touch: true,
                pen: false,
                clear_sample: true,
            }),
            // Touch does not hover.
            _ => None,
        };
    }

    // Pen (`PT_PEN`).
    let mut held = pointer_buttons(flags);
    // A pen contact that omits explicit button flags still holds a button:
    // secondary when the barrel switch is held, otherwise primary.
    if held == 0 && flags & INCONTACT != 0 {
        held = if barrel { 1 << 1 } else { 1 };
    }
    let change = pointer_button_change(button_change);
    match msg {
        WM_POINTERENTER => Some(PointerStep {
            kind: PointerKind::Move,
            button: 0,
            buttons: held,
            touch: false,
            pen: true,
            clear_sample: false,
        }),
        WM_POINTERLEAVE => Some(PointerStep {
            kind: PointerKind::Leave,
            button: 0,
            buttons: 0,
            touch: false,
            pen: true,
            clear_sample: true,
        }),
        WM_POINTERCAPTURECHANGED => Some(PointerStep {
            kind: PointerKind::Cancel,
            button: 0,
            buttons: 0,
            touch: false,
            pen: true,
            clear_sample: true,
        }),
        WM_POINTERDOWN => {
            if flags & CANCELED != 0 {
                return Some(PointerStep {
                    kind: PointerKind::Cancel,
                    button: 0,
                    buttons: 0,
                    touch: false,
                    pen: true,
                    clear_sample: true,
                });
            }
            let button = match change {
                Some((b, true)) => b,
                _ => first_button(held),
            };
            Some(PointerStep {
                kind: PointerKind::Down,
                button,
                buttons: held | (1 << button),
                touch: false,
                pen: true,
                clear_sample: false,
            })
        }
        WM_POINTERUP => {
            if flags & CANCELED != 0 {
                return Some(PointerStep {
                    kind: PointerKind::Cancel,
                    button: 0,
                    buttons: 0,
                    touch: false,
                    pen: true,
                    clear_sample: true,
                });
            }
            let button = match change {
                Some((b, false)) => b,
                _ => 0,
            };
            Some(PointerStep {
                kind: PointerKind::Up,
                button,
                buttons: held & !(1 << button),
                touch: false,
                pen: true,
                clear_sample: flags & INRANGE == 0,
            })
        }
        WM_POINTERUPDATE => {
            if flags & CANCELED != 0 {
                return Some(PointerStep {
                    kind: PointerKind::Cancel,
                    button: 0,
                    buttons: 0,
                    touch: false,
                    pen: true,
                    clear_sample: true,
                });
            }
            match change {
                Some((button, true)) => Some(PointerStep {
                    kind: PointerKind::Down,
                    button,
                    buttons: held | (1 << button),
                    touch: false,
                    pen: true,
                    clear_sample: false,
                }),
                Some((button, false)) => Some(PointerStep {
                    kind: PointerKind::Up,
                    button,
                    buttons: held & !(1 << button),
                    touch: false,
                    pen: true,
                    clear_sample: false,
                }),
                None => Some(PointerStep {
                    kind: PointerKind::Move,
                    button: 0,
                    buttons: held,
                    touch: false,
                    pen: true,
                    clear_sample: false,
                }),
            }
        }
        _ => None,
    }
}

/// A touch's or a pen's `WM_POINTER*` message: its point is in `hwnd`'s
/// client area at `scale` (the window whose root view picks it: an
/// overlay's popup passes its overlay's window, [`popup_message`], with
/// `popup` set to the popup's own `HWND`). The mouse's come as mouse
/// messages: `None`.
fn touch_or_pen(
    surface: &Rc<Surface>,
    hwnd: HWND,
    scale: f32,
    msg: u32,
    wparam: WPARAM,
    popup: Option<HWND>,
) -> Option<LRESULT> {
    // POINTER_FLAGS: INRANGE.
    const INRANGE: u32 = 0x0000_0002;
    let id = (wparam.0 & 0xFFFF) as u32;
    let pointer = id + 2;
    let mut info = POINTER_INFO::default();
    // SAFETY: a local out value; fails for ids that are gone.
    if unsafe { GetPointerInfo(id, &mut info) }.is_err() {
        // If Windows already discarded the pointer frame before delivering
        // capture loss or pen leave, still cancel/leave any known pointer.
        if let Some(is_pen) = crate::input::known_pointer_is_pen(pointer) {
            let kind = match msg {
                WM_POINTERCAPTURECHANGED => Some(PointerKind::Cancel),
                WM_POINTERLEAVE if is_pen => Some(PointerKind::Leave),
                _ => None,
            };
            if let Some(kind) = kind {
                crate::input::pointer(
                    surface,
                    PointerEvent {
                        kind,
                        x: -1.0,
                        y: -1.0,
                        button: 0,
                        buttons: 0,
                        pointer,
                        touch: !is_pen,
                        pen: is_pen,
                        time: surface.clock(),
                        modifiers: modifiers(),
                        clicks: 0,
                    },
                );
                crate::input::set_pen_sample(pointer, None);
                return Some(LRESULT(0));
            }
        }
        return None;
    }
    let pointer_type = info.pointerType.0 as u32;
    // PT_MOUSE (4) comes as mouse messages; touch (2) ignores enter/leave.
    if pointer_type != 2 && pointer_type != 3 {
        return None;
    }
    if pointer_type == 2 && matches!(msg, WM_POINTERENTER | WM_POINTERLEAVE) {
        return None;
    }
    let is_pen = pointer_type == 3;
    // Leaving an overlay popup directly back onto its owner window keeps
    // hover on the shared root, matching `WM_MOUSELEAVE` in `popup_message`.
    if is_pen
        && msg == WM_POINTERLEAVE
        && popup.is_some()
        && info.pointerFlags.0 & INRANGE != 0
        // SAFETY: plain query on screen coordinates.
        && unsafe { WindowFromPoint(info.ptPixelLocation) } == hwnd
    {
        return Some(LRESULT(0));
    }
    let mut p = info.ptPixelLocation;
    // SAFETY: plain call.
    let _ = unsafe { ScreenToClient(hwnd, &mut p) };

    let time = surface.clock();
    let history = matches!(msg, WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP);
    let sample = pen_sample(id, is_pen, hwnd, scale, time, history);
    let barrel = sample.as_ref().is_some_and(|s| s.barrel);
    let step = pointer_step(
        msg,
        pointer_type,
        info.pointerFlags.0,
        info.ButtonChangeType.0,
        barrel,
    )?;
    if let Some(sample) = sample {
        crate::input::set_pen_sample(pointer, Some(sample));
    }
    let (x, y) = (p.x as f32 / scale, p.y as f32 / scale);
    if step.kind == PointerKind::Down && popup.is_none() && !crate::input::raw_at(surface, x, y) {
        take_keyboard(hwnd);
    }
    let clicks = if step.kind == PointerKind::Down && step.pen {
        data(hwnd).map_or(1, |d| {
            count_clicks_in(&d.last_press, step.button, (p.x, p.y))
        })
    } else {
        1
    };
    crate::input::pointer(
        surface,
        PointerEvent {
            kind: step.kind,
            x,
            y,
            button: step.button,
            buttons: step.buttons,
            pointer,
            touch: step.touch,
            pen: step.pen,
            time,
            modifiers: modifiers(),
            clicks,
        },
    );
    if step.clear_sample {
        crate::input::set_pen_sample(pointer, None);
    }
    // Handled pointer messages never reach `DefWindowProc`, so a pen gets
    // no `WM_SETCURSOR`: the resize arrow it showed over the frame would
    // stay (#6362). Set the cursor of the view under the pen, as
    // `WM_SETCURSOR` does for the mouse, only over the client area (a
    // custom title bar's caption keeps the system's cursor).
    if step.pen && !matches!(step.kind, PointerKind::Cancel | PointerKind::Leave) {
        let over_client = popup.is_some() || {
            let screen = info.ptPixelLocation;
            // SAFETY: the window's own hit test, with plain values.
            let hit = unsafe {
                SendMessageW(
                    hwnd,
                    WM_NCHITTEST,
                    None,
                    Some(LPARAM(
                        ((screen.y as u16 as isize) << 16) | screen.x as u16 as isize,
                    )),
                )
            };
            hit.0 as u32 == HTCLIENT
        };
        if over_client {
            set_cursor(hwnd, crate::input::cursor(surface, x, y));
        }
    }
    Some(LRESULT(0))
}

/// The pressure and tilt contact `id` reports (`pen`: a pen, else a
/// finger), from `GetPointerPenInfo` / `GetPointerTouchInfo`; for a pen,
/// also its eraser and barrel button and (when `history` is set) the samples
/// merged into the message (`hwnd`'s points at `scale`, `time` being the
/// message's [`crate::input::PointerEvent::time`]). Returns `None` when the
/// pointer info query fails so callers keep any last-known pen metadata
/// during cancel/leave dispatch.
fn pen_sample(
    id: u32,
    pen: bool,
    hwnd: HWND,
    scale: f32,
    time: f64,
    history: bool,
) -> Option<crate::input::PenSample> {
    use windows::Win32::UI::Input::Pointer::{
        GetPointerPenInfo, GetPointerTouchInfo, POINTER_PEN_INFO, POINTER_TOUCH_INFO,
    };
    // PEN_FLAG_BARREL, PEN_FLAG_INVERTED, PEN_FLAG_ERASER.
    const BARREL: u32 = 0x1;
    const INVERTED: u32 = 0x2;
    const ERASER: u32 = 0x4;
    if pen {
        let mut info = POINTER_PEN_INFO::default();
        // SAFETY: a local out value.
        if unsafe { GetPointerPenInfo(id, &mut info) }.is_err() {
            return None;
        }
        let (pressure, tilt) = pen_values(&info);
        Some(crate::input::PenSample {
            pen: true,
            pressure,
            tilt,
            eraser: info.penFlags & (ERASER | INVERTED) != 0,
            barrel: info.penFlags & BARREL != 0,
            merged: if history {
                pen_history(id, &info, hwnd, scale, time)
            } else {
                Vec::new()
            },
        })
    } else {
        // TOUCH_MASK_PRESSURE.
        const TOUCH_PRESSURE: u32 = 0x4;
        let mut info = POINTER_TOUCH_INFO::default();
        // SAFETY: a local out value.
        if unsafe { GetPointerTouchInfo(id, &mut info) }.is_err() {
            return None;
        }
        let pressure = (info.touchMask & TOUCH_PRESSURE != 0)
            .then(|| (info.pressure as f32 / 1024.0).clamp(0.0, 1.0));
        Some(crate::input::PenSample {
            pen: false,
            pressure,
            tilt: (0.0, 0.0),
            eraser: false,
            barrel: false,
            merged: Vec::new(),
        })
    }
}

/// The pressure (0 to 1, when sensed) and tilt (degrees) of a pen sample.
fn pen_values(
    info: &windows::Win32::UI::Input::Pointer::POINTER_PEN_INFO,
) -> (Option<f32>, (f32, f32)) {
    // PEN_MASK_PRESSURE, PEN_MASK_TILT_X, PEN_MASK_TILT_Y.
    const PRESSURE: u32 = 0x1;
    const TILT_X: u32 = 0x4;
    const TILT_Y: u32 = 0x8;
    let mask = info.penMask;
    let pressure = (mask & PRESSURE != 0).then(|| (info.pressure as f32 / 1024.0).clamp(0.0, 1.0));
    let tilt_x = if mask & TILT_X != 0 {
        info.tiltX as f32
    } else {
        0.0
    };
    let tilt_y = if mask & TILT_Y != 0 {
        info.tiltY as f32
    } else {
        0.0
    };
    (pressure, (tilt_x, tilt_y))
}

/// The pen samples the system merged into the message of pen `id` whose
/// own sample is `current` (`GetPointerPenInfoHistory`), oldest first and
/// without `current`, in `hwnd`'s points at `scale`. Their times count back
/// from `time` (the message's) by the performance counter, or by `dwTime`
/// when there is none.
fn pen_history(
    id: u32,
    current: &windows::Win32::UI::Input::Pointer::POINTER_PEN_INFO,
    hwnd: HWND,
    scale: f32,
    time: f64,
) -> Vec<crate::input::MergedSample> {
    use windows::Win32::{
        System::Performance::QueryPerformanceFrequency,
        UI::Input::Pointer::{GetPointerPenInfoHistory, POINTER_PEN_INFO},
    };
    let count = current.pointerInfo.historyCount;
    if count < 2 {
        return Vec::new();
    }
    let mut entries = vec![POINTER_PEN_INFO::default(); count as usize];
    let mut n = count;
    // SAFETY: `entries` holds `n` values.
    if unsafe { GetPointerPenInfoHistory(id, &mut n, Some(entries.as_mut_ptr())) }.is_err() {
        return Vec::new();
    }
    entries.truncate(n.min(count) as usize);
    let mut frequency = 0i64;
    // SAFETY: a local out value.
    let _ = unsafe { QueryPerformanceFrequency(&mut frequency) };
    let now = &current.pointerInfo;
    // Newest first, the first being the message's own sample.
    entries
        .iter()
        .skip(1)
        .rev()
        .map(|entry| {
            let at = &entry.pointerInfo;
            let ago = if frequency > 0 && now.PerformanceCount != 0 && at.PerformanceCount != 0 {
                now.PerformanceCount.saturating_sub(at.PerformanceCount) as f64 / frequency as f64
            } else {
                now.dwTime.wrapping_sub(at.dwTime) as f64 / 1000.0
            };
            let mut p = at.ptPixelLocation;
            // SAFETY: plain call.
            let _ = unsafe { ScreenToClient(hwnd, &mut p) };
            let (pressure, tilt) = pen_values(entry);
            crate::input::MergedSample {
                x: p.x as f32 / scale,
                y: p.y as f32 / scale,
                pressure,
                tilt,
                time: time - ago,
            }
        })
        .collect()
}

/// True when a mouse message was synthesized from touch or pen input,
/// which comes as `WM_POINTER*` messages too.
pub(crate) fn from_touch() -> bool {
    // MI_WP_SIGNATURE in the extra info marks synthesized mouse messages.
    // SAFETY: plain call.
    let extra = unsafe { GetMessageExtraInfo() }.0 as usize;
    extra & 0xFFFF_FF00 == 0xFF51_5700
}

fn button_of(msg: u32, wparam: WPARAM) -> u8 {
    match msg {
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK => 0,
        WM_RBUTTONDOWN | WM_RBUTTONUP | WM_RBUTTONDBLCLK => 1,
        WM_MBUTTONDOWN | WM_MBUTTONUP | WM_MBUTTONDBLCLK => 2,
        // XBUTTON1 (back) is 3, XBUTTON2 (forward) 4.
        _ => {
            if (wparam.0 >> 16) & 0xFFFF == 1 {
                3
            } else {
                4
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct MousePress {
    button: u8,
    time: u32,
    point: (i32, i32),
    count: u32,
}

fn next_press(
    last: Option<MousePress>,
    button: u8,
    time: u32,
    point: (i32, i32),
    max_ms: u32,
    max_offset: (i32, i32),
) -> MousePress {
    let count = last
        .filter(|last| {
            button == last.button
                && time.wrapping_sub(last.time) <= max_ms
                && (point.0 - last.point.0).abs() <= max_offset.0
                && (point.1 - last.point.1).abs() <= max_offset.1
        })
        .map_or(1, |last| last.count + 1);
    MousePress {
        button,
        time,
        point,
        count,
    }
}

fn count_clicks(data: &WindowData, button: u8, lparam: LPARAM) -> u32 {
    count_clicks_in(&data.last_press, button, (lo(lparam.0), hi(lparam.0)))
}

/// Counts a press of `button` at `p`, in device pixels of the window whose
/// presses `last` follows, as the system counts a double click: same button,
/// within the double-click time and box of the last press.
fn count_clicks_in(last: &Cell<Option<MousePress>>, button: u8, p: (i32, i32)) -> u32 {
    // SAFETY: plain system queries.
    let (time, max_ms, max_x, max_y) = unsafe {
        (
            GetMessageTime() as u32,
            windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime(),
            GetSystemMetrics(SM_CXDOUBLECLK),
            GetSystemMetrics(SM_CYDOUBLECLK),
        )
    };
    let press = next_press(last.get(), button, time, p, max_ms, (max_x / 2, max_y / 2));
    last.set(Some(press));
    press.count
}

/// The mouse buttons a mouse message's `wparam` holds (`MK_LBUTTON`,
/// `MK_RBUTTON`, `MK_MBUTTON`, `MK_XBUTTON1`, `MK_XBUTTON2`), bit `n` for
/// button `n` as [`PointerEvent::button`] numbers them.
fn held_buttons(wparam: WPARAM) -> u8 {
    const BUTTON_KEYS: [usize; 5] = [0x1, 0x2, 0x10, 0x20, 0x40];
    (0..5)
        .filter(|&b| wparam.0 & BUTTON_KEYS[b] != 0)
        .fold(0, |held, b| held | 1 << b)
}

fn mouse_event(
    kind: PointerKind,
    x: f32,
    y: f32,
    button: u8,
    buttons: u8,
    clicks: u32,
    surface: &Surface,
) -> PointerEvent {
    PointerEvent {
        kind,
        x,
        y,
        button,
        buttons,
        pointer: 1,
        touch: false,
        pen: false,
        time: surface.clock(),
        modifiers: modifiers(),
        clicks,
    }
}

/// Clears any held mouse-button mask when `hwnd` no longer owns Win32
/// mouse capture (for example after a modal resize/move loop or a
/// maximize/restore transition swallowed the button release), sending a
/// `PointerKind::Cancel` so the surface's pointer state recovers cleanly.
fn clear_uncaptured_buttons(surface: &Rc<Surface>, hwnd: HWND, data: &WindowData) {
    if data.buttons.get() != 0 {
        // SAFETY: plain query on this thread.
        let captured = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetCapture() };
        if captured != hwnd {
            data.buttons.set(0);
            crate::input::pointer(
                surface,
                mouse_event(PointerKind::Cancel, -1.0, -1.0, 0, 0, 0, surface),
            );
        }
    }
}

/// A click of the primary button that the window held back
/// ([`crate::chrome::WindowPress`]): down at `from`, up at `to` (client
/// points).
pub(crate) fn click(surface: &Rc<Surface>, from: (f32, f32), to: (f32, f32)) {
    let down = mouse_event(PointerKind::Down, from.0, from.1, 0, 1, 1, surface);
    crate::input::pointer(surface, down);
    let up = mouse_event(PointerKind::Up, to.0, to.1, 0, 0, 1, surface);
    crate::input::pointer(surface, up);
}

/// The pointer moved over a view of the app's that answers as the frame
/// (`windowDrag`, `windowControl`, `windowResize`) at `at` (client
/// points), or left the app's content (`None`): the views hear it as the
/// client area's moves, for their hover styles. A leave message's look at
/// where the pointer is ([`crate::chrome::track`]) reports the same way.
pub(crate) fn nc_pointer(surface: &Rc<Surface>, at: Option<(f32, f32)>) {
    let (kind, x, y, buttons, clicks) = region_pointer(at, buttons_down());
    crate::input::pointer(
        surface,
        mouse_event(kind, x, y, 0, buttons, clicks, surface),
    );
}

/// As [`nc_pointer`], for the first look after the system held window
/// `hwnd`'s pointer ([`crate::chrome::hold_ended`]). The press that began
/// the hold was never the views': its button, should it still be down
/// (the move loop ended by Escape, a press let go as stale), would tell
/// them of a drag they never saw start. Only the buttons the window heard
/// go down count ([`WindowData::buttons`], a client drag the app follows);
/// a drag begun in another window loses its button for this one move,
/// and its next move carries it again.
pub(crate) fn hold_pointer(surface: &Rc<Surface>, hwnd: HWND, at: Option<(f32, f32)>) {
    let heard = data(hwnd).map_or(0, |d| d.buttons.get());
    let (kind, x, y, buttons, clicks) = region_pointer(at, buttons_down() & heard);
    crate::input::pointer(
        surface,
        mouse_event(kind, x, y, 0, buttons, clicks, surface),
    );
}

/// The logical primary button is down now ([`buttons_down`]).
pub(crate) fn primary_down() -> bool {
    buttons_down() & 1 != 0
}

/// What [`nc_pointer`] reports: a move at `at` with the buttons held
/// (`held`, as [`PointerEvent::buttons`] numbers them: a move without them
/// would tell the views the drag's button went up), or a leave, which has
/// neither a place nor buttons. Kind, x, y, buttons, clicks.
fn region_pointer(at: Option<(f32, f32)>, held: u8) -> (PointerKind, f32, f32, u8, u32) {
    match at {
        Some((x, y)) => (PointerKind::Move, x, y, held, 1),
        None => (PointerKind::Leave, -1.0, -1.0, 0, 0),
    }
}

/// Window `hwnd`'s mouse leave tracking.
pub(crate) fn tracking(hwnd: HWND) -> Option<TrackingRef> {
    data(hwnd).map(TrackingRef)
}

/// The buttons held now, numbered as [`held_buttons`] numbers a client
/// mouse message's. A non-client message and a leave carry none, and the
/// window's own presses ([`WindowData::buttons`]) miss a drag that began
/// outside it, so they come from `GetAsyncKeyState`, which is documented
/// to report the physical buttons (swapped into the logical ones with
/// `SM_SWAPBUTTON`, [`mouse_keys`]). The trade-off: it reads the buttons
/// now, not as of the message being handled, so under a backlog a queued
/// non-client move can disagree with a client move's `MK_*` keys. It is
/// used because the thread's own key state (`GetKeyState`) never sees a
/// drag begun in another thread's window.
fn buttons_down() -> u8 {
    // SAFETY: a plain query.
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    // SAFETY: plain state queries.
    let keys = mouse_keys(|vk| unsafe { GetAsyncKeyState(vk.0 as i32) } < 0, swapped);
    held_buttons(WPARAM(keys))
}

/// The `MK_*` keys of the logical buttons held, from `is_down`, the state
/// of each physical button's virtual key, and `swapped`, the system's
/// `SM_SWAPBUTTON` ([`logical_keys`]).
fn mouse_keys(is_down: impl Fn(VIRTUAL_KEY) -> bool, swapped: bool) -> usize {
    const KEYS: [(VIRTUAL_KEY, usize); 5] = [
        (VK_LBUTTON, 0x1),
        (VK_RBUTTON, 0x2),
        (VK_MBUTTON, 0x10),
        (VK_XBUTTON1, 0x20),
        (VK_XBUTTON2, 0x40),
    ];
    let physical = KEYS
        .iter()
        .filter(|(vk, _)| is_down(*vk))
        .fold(0, |keys, (_, mk)| keys | mk);
    logical_keys(physical, swapped)
}

/// The `MK_*` keys of the logical buttons, from those of the physical
/// buttons held (`physical`, `VK_LBUTTON` being the physical left one):
/// with the buttons swapped (`SM_SWAPBUTTON`, a left-handed mouse) the
/// physical left button is the logical right one, as the mouse messages
/// say, and the other way round. The middle and X buttons are never
/// swapped.
fn logical_keys(physical: usize, swapped: bool) -> usize {
    const LEFT: usize = 0x1;
    const RIGHT: usize = 0x2;
    if !swapped {
        return physical;
    }
    let left = if physical & LEFT != 0 { RIGHT } else { 0 };
    let right = if physical & RIGHT != 0 { LEFT } else { 0 };
    (physical & !(LEFT | RIGHT)) | left | right
}

thread_local! {
    /// Cached vertical scroll lines per wheel notch (`SPI_GETWHEELSCROLLLINES`).
    static WHEEL_LINES: Cell<Option<f32>> = const { Cell::new(None) };
    /// Cached horizontal scroll characters per wheel notch (`SPI_GETWHEELSCROLLCHARS`).
    static WHEEL_CHARS: Cell<Option<f32>> = const { Cell::new(None) };
}

/// Converts a raw `SPI_GETWHEELSCROLLLINES` or `SPI_GETWHEELSCROLLCHARS`
/// value into the clamped step count per wheel notch.
fn wheel_steps(raw: u32) -> f32 {
    // "One screen at a time" (`u32::MAX`) scrolls a generous amount.
    if raw == u32::MAX {
        20.0
    } else {
        raw.clamp(1, 20) as f32
    }
}

/// Queries a `u32` wheel-scroll setting (`SPI_GETWHEELSCROLLLINES` or
/// `SPI_GETWHEELSCROLLCHARS`), defaulting to 3 when the query fails.
fn query_wheel_steps(action: SYSTEM_PARAMETERS_INFO_ACTION) -> f32 {
    let mut steps: u32 = 3;
    // SAFETY: a u32 out value, as `SPI_GETWHEELSCROLLLINES` and
    // `SPI_GETWHEELSCROLLCHARS` expect.
    let _ = unsafe {
        SystemParametersInfoW(
            action,
            0,
            Some(&mut steps as *mut u32 as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    wheel_steps(steps)
}

/// Lines one vertical wheel notch scrolls (the user's setting, 3 by default).
pub(crate) fn lines_per_notch() -> f32 {
    if let Some(lines) = WHEEL_LINES.with(Cell::get) {
        return lines;
    }
    let lines = query_wheel_steps(SPI_GETWHEELSCROLLLINES);
    WHEEL_LINES.with(|c| c.set(Some(lines)));
    lines
}

/// Characters one horizontal wheel notch scrolls (the user's setting, 3 by default).
pub(crate) fn chars_per_notch() -> f32 {
    if let Some(chars) = WHEEL_CHARS.with(Cell::get) {
        return chars;
    }
    let chars = query_wheel_steps(SPI_GETWHEELSCROLLCHARS);
    WHEEL_CHARS.with(|c| c.set(Some(chars)));
    chars
}

/// Clears cached wheel-scroll settings so the next wheel event re-reads
/// `SPI_GETWHEELSCROLLLINES` and `SPI_GETWHEELSCROLLCHARS`.
pub(crate) fn clear_wheel_settings() {
    WHEEL_LINES.with(|c| c.set(None));
    WHEEL_CHARS.with(|c| c.set(None));
}

#[cfg(test)]
pub(crate) fn set_wheel_settings_for_test(lines: Option<f32>, chars: Option<f32>) {
    WHEEL_LINES.with(|c| c.set(lines));
    WHEEL_CHARS.with(|c| c.set(chars));
}

#[cfg(test)]
fn cached_wheel_settings_for_test() -> (Option<f32>, Option<f32>) {
    (WHEEL_LINES.with(Cell::get), WHEEL_CHARS.with(Cell::get))
}

/// The popup window of an overlay shown beyond its window ([`crate::popup`]) and the window its
/// overlay belongs to.
pub(crate) struct PopupInput<'a> {
    /// The popup window.
    pub(crate) hwnd: HWND,
    /// Its overlay's window, and that window's root view.
    pub(crate) owner: HWND,
    pub(crate) root: NodeId,
    /// A mouse button went down in the popup and has not come up: losing
    /// the capture cancels the press.
    pub(crate) pressed: &'a Cell<bool>,
    /// The popup's last press, counting its clicks when its window keeps
    /// none of its own (not one of this thread's NSH windows).
    pub(crate) last_press: &'a Cell<Option<MousePress>>,
}

/// Mouse, touch and pen input of the popup window of an overlay shown beyond its window
/// ([`crate::popup`]): its window's, at the same point of the root view,
/// where the overlay's views are. The popup holds the capture of its own
/// presses; the wheel and the cursor are its window's, which find the
/// pointer on the screen.
pub(crate) fn popup_message(
    surface: &Rc<Surface>,
    float: PopupInput<'_>,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    use windows::Win32::{
        Graphics::Gdi::MapWindowPoints,
        UI::Input::KeyboardAndMouse::{GetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
    };
    if users_pointer(msg) && (surface.testing() || agent_holds(msg)) {
        return None;
    }
    let PopupInput {
        hwnd,
        owner: main,
        root,
        pressed,
        last_press,
    } = float;
    // A window of the app's own: its input is picked in its root view.
    let _root = (root != ROOT_ID)
        .then(|| crate::app_window::enter(surface, root))
        .flatten();
    let scale = match root {
        ROOT_ID => surface.scale(),
        _ => dpi(main) as f32 / 96.0,
    };
    // The point in its window's device pixels.
    let at_px = |l: LPARAM| {
        let mut p = [POINT {
            x: lo(l.0),
            y: hi(l.0),
        }];
        // SAFETY: a plain call with a local buffer.
        unsafe { MapWindowPoints(Some(hwnd), Some(main), &mut p) };
        (p[0].x, p[0].y)
    };
    let at = |l: LPARAM| {
        let (x, y) = at_px(l);
        (x as f32 / scale, y as f32 / scale)
    };
    // SAFETY: a plain query.
    let captured = || unsafe { GetCapture() } == hwnd;
    match msg {
        WM_MOUSEMOVE => {
            if from_touch() {
                return Some(LRESULT(0));
            }
            let mut track = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            // SAFETY: a local structure of the right size.
            let _ = unsafe { TrackMouseEvent(&mut track) };
            let (x, y) = at(lparam);
            crate::input::pointer(
                surface,
                mouse_event(PointerKind::Move, x, y, 0, held_buttons(wparam), 1, surface),
            );
            Some(LRESULT(0))
        }
        WM_MOUSELEAVE => {
            // Gone to its window, whose own moves tell the views from now
            // on; or to another popup of its window (a submenu's), which
            // reports where the pointer is after this leave; or past them
            // all: the hover ends.
            let mut p = POINT::default();
            // SAFETY: plain calls with a local out value.
            let under = unsafe {
                let _ = GetCursorPos(&mut p);
                WindowFromPoint(p)
            };
            // Still over this popup: the leave tracking a move it reported
            // itself (`popup::report_pointer`) armed while the system's last
            // move went to another window. Reporting again would leave again
            // at once, a loop of posted messages that keeps frames from
            // drawing; the next real move arms the tracking anew.
            if under == hwnd {
                return Some(LRESULT(0));
            }
            let over_main = under == main;
            let over_popup = !over_main && crate::popup::pointer_left_for_popup(surface, main);
            if !over_main && !over_popup && !captured() {
                crate::input::pointer(
                    surface,
                    mouse_event(PointerKind::Leave, -1.0, -1.0, 0, 0, 0, surface),
                );
            }
            Some(LRESULT(0))
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_LBUTTONDBLCLK
        | WM_RBUTTONDBLCLK | WM_MBUTTONDBLCLK | WM_XBUTTONDBLCLK => {
            if from_touch() {
                return Some(LRESULT(0));
            }
            if !captured() {
                // SAFETY: a plain call on this window.
                unsafe { SetCapture(hwnd) };
            }
            pressed.set(true);
            let (x, y) = at(lparam);
            if !crate::input::raw_at(surface, x, y) {
                take_keyboard(main);
            }
            let button = button_of(msg, wparam);
            // Counted with its window's presses, in its window's pixels: a
            // double click that starts on the window and ends over the
            // overlay is one double click, as the user sees it.
            let px = at_px(lparam);
            let clicks = match data(main) {
                Some(owner) => count_clicks_in(&owner.last_press, button, px),
                None => count_clicks_in(last_press, button, px),
            };
            crate::input::pointer(
                surface,
                mouse_event(
                    PointerKind::Down,
                    x,
                    y,
                    button,
                    held_buttons(wparam),
                    clicks,
                    surface,
                ),
            );
            Some(LRESULT(0))
        }
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => {
            if from_touch() {
                return Some(LRESULT(0));
            }
            let (x, y) = at(lparam);
            let held = held_buttons(wparam);
            crate::input::pointer(
                surface,
                mouse_event(
                    PointerKind::Up,
                    x,
                    y,
                    button_of(msg, wparam),
                    held,
                    1,
                    surface,
                ),
            );
            if held == 0 {
                // Released here: the capture change it brings cancels
                // nothing.
                pressed.set(false);
                if captured() {
                    // SAFETY: a plain call.
                    let _ = unsafe { ReleaseCapture() };
                }
            }
            // X buttons must return TRUE.
            Some(LRESULT(1))
        }
        // The capture went with a button still down (Alt+Tab, another
        // window took it): the press is cancelled, as in a window.
        WM_CAPTURECHANGED => {
            if pressed.replace(false) {
                crate::input::pointer(
                    surface,
                    mouse_event(PointerKind::Cancel, -1.0, -1.0, 0, 0, 0, surface),
                );
            }
            Some(LRESULT(0))
        }
        // Touches and pens: at the same point of its window's client area.
        WM_POINTERENTER
        | WM_POINTERLEAVE
        | WM_POINTERDOWN
        | WM_POINTERUPDATE
        | WM_POINTERUP
        | WM_POINTERCAPTURECHANGED => touch_or_pen(surface, main, scale, msg, wparam, Some(hwnd)),
        // SAFETY: its window, of this thread, handles it as its own: a
        // wheel's position is on the screen.
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            Some(unsafe { SendMessageW(main, msg, Some(wparam), Some(lparam)) })
        }
        WM_SETCURSOR => {
            update_cursor(surface, main, scale);
            Some(LRESULT(1))
        }
        _ => None,
    }
}

/// Sets the cursor of what is under the mouse in the client area.
fn update_cursor(surface: &Rc<Surface>, hwnd: HWND, scale: f32) {
    let mut p = POINT::default();
    // SAFETY: plain calls with local out values.
    unsafe {
        let _ = GetCursorPos(&mut p);
        let _ = ScreenToClient(hwnd, &mut p);
    }
    set_cursor(
        hwnd,
        crate::input::cursor(surface, p.x as f32 / scale, p.y as f32 / scale),
    );
}

/// True when the system cursor currently lies over `hwnd` (or one of its
/// overlay popup windows). Used before content-driven hover repicks so an
/// inactive or occluded window skips repicking stale coordinates without
/// firing a spurious `MouseLeave`.
pub(crate) fn cursor_over(surface: &Surface, hwnd: HWND) -> bool {
    let mut p = POINT::default();
    // SAFETY: plain calls with a local out value.
    let over = unsafe {
        if GetCursorPos(&mut p).is_err() {
            return false;
        }
        // `WindowFromPoint` returns the deepest child HWND, so over a WebView2
        // or native-component child window this skips NSH repick because those
        // children own their own hover.
        WindowFromPoint(p)
    };
    over == hwnd || crate::popup::is_popup_of_host(surface, hwnd, over)
}

/// A style batch does not trigger `WM_SETCURSOR`: apply its cursor at the
/// resting mouse, keeping other windows and non-client cursors intact.
pub(crate) fn refresh_cursor(surface: &Rc<Surface>) {
    let mut p = POINT::default();
    // SAFETY: plain calls with a local out value.
    let hwnd = unsafe {
        if GetCursorPos(&mut p).is_err() {
            return;
        }
        WindowFromPoint(p)
    };
    // An overlay's popup ([`crate::popup`]): its window's cursor, at
    // the same point (`popup_message`). A popup is all client area.
    if crate::popup::is_popup_of(surface, hwnd) {
        // SAFETY: a window of this thread, with plain values.
        unsafe {
            SendMessageW(
                hwnd,
                WM_SETCURSOR,
                Some(WPARAM(hwnd.0 as usize)),
                Some(LPARAM(HTCLIENT as isize)),
            );
        }
        return;
    }
    // The window may show its own dialog root rather than the host surface.
    if !surface_of(hwnd)
        .is_some_and(|owner| Rc::ptr_eq(&owner, surface) || hwnd == surface.display_hwnd())
    {
        return;
    }
    // SAFETY: plain calls with a local value; the hit test is the window's
    // own (a custom title bar's caption is not the client area).
    let over = unsafe {
        SendMessageW(
            hwnd,
            WM_NCHITTEST,
            None,
            Some(LPARAM(((p.y as u16 as isize) << 16) | p.x as u16 as isize)),
        )
        .0 as u32
            == HTCLIENT
    };
    if over {
        // SAFETY: the owned window chooses its input root and scale.
        unsafe {
            SendMessageW(
                hwnd,
                WM_SETCURSOR,
                Some(WPARAM(hwnd.0 as usize)),
                Some(LPARAM(HTCLIENT as isize)),
            );
        }
    }
}

/// Sets the cursor shown over the window.
pub(crate) fn set_cursor(hwnd: HWND, cursor: crate::input::Cursor) {
    use crate::input::Cursor;
    let id = match cursor {
        Cursor::Hidden => {
            // SAFETY: plain call; no cursor is shown over the window.
            unsafe { SetCursor(None) };
            return;
        }
        Cursor::Native(handle) => {
            // SAFETY: a cursor handle WebView2 gave (system cursors and its
            // own stay valid while it shows them).
            unsafe { SetCursor(Some(HCURSOR(handle as *mut _))) };
            return;
        }
        Cursor::Arrow => IDC_ARROW,
        Cursor::Hand => IDC_HAND,
        Cursor::VerticalText if crate::cursor::set_vertical_text(dpi(hwnd)) => return,
        Cursor::Text | Cursor::VerticalText => IDC_IBEAM,
        Cursor::Crosshair => IDC_CROSS,
        Cursor::Move => IDC_SIZEALL,
        Cursor::NotAllowed => IDC_NO,
        Cursor::ResizeEw => IDC_SIZEWE,
        Cursor::ResizeNs => IDC_SIZENS,
        Cursor::ResizeNwse => IDC_SIZENWSE,
        Cursor::ResizeNesw => IDC_SIZENESW,
        Cursor::Wait => IDC_WAIT,
        Cursor::Progress => IDC_APPSTARTING,
        Cursor::Help => IDC_HELP,
    };
    // SAFETY: system cursors are shared resources.
    unsafe {
        if let Ok(c) = LoadCursorW(None, id) {
            SetCursor(Some(c));
        }
    }
}

struct TickerShared {
    hwnd: isize,
    /// Frames are wanted.
    running: AtomicBool,
    /// Earliest composition to post, in nanoseconds since the ticker
    /// started. Zero lets the next composition through.
    not_before: AtomicU64,
    epoch: std::time::Instant,
    /// A tick is posted and not handled yet.
    pending: AtomicBool,
    /// The ticker is dropped: the thread ends.
    quit: AtomicBool,
}

impl TickerShared {
    fn due(&self) -> bool {
        let at = self.not_before.load(Ordering::Acquire);
        at == 0 || self.epoch.elapsed().as_nanos() >= u128::from(at)
    }
}

/// An animation's next slot on the ticker's clock, in seconds.
#[derive(Clone, Copy)]
struct Cadence {
    hz: f32,
    next: f64,
}

impl Cadence {
    /// Carry fractional slots across display frames (e.g. 24 Hz on 60 Hz).
    /// A stall or rate change starts a new period, without catch-up frames.
    fn advance(previous: Option<Self>, hz: f32, now: f64) -> Self {
        let period = 1.0 / f64::from(hz);
        let base = match previous {
            // Another animation ended before this slot. Keep the slot
            // for the animations still running at the same rate.
            Some(slot) if slot.hz == hz && nanos(now) < nanos(slot.next) => return slot,
            Some(slot) if slot.hz == hz && now - slot.next < period => slot.next,
            _ => now,
        };
        Self {
            hz,
            next: base + period,
        }
    }

    /// Never sample early: a stepped easing would repeat the previous
    /// step. Only an earlier finite deadline needs an extra frame.
    fn not_before(self, deadline: Option<f64>) -> u64 {
        nanos(deadline.map_or(self.next, |end| self.next.min(end)))
    }
}

/// Compare fractional animation slots and the ticker at the same precision.
fn nanos(seconds: f64) -> u64 {
    (seconds * 1e9).round() as u64
}

/// Paces animation frames to the compositor: while running, a thread waits
/// for each composition (`DwmFlush`) and posts [`WM_NSH_TICK`] when a frame
/// is due and none is pending. While nothing composes (`DwmFlush`
/// fails: a locked or remote session) no frames are shown, so none are
/// ticked: the thread asks again every [`COMPOSITION_RETRY`], and the
/// surface keeps the times its animations end with a timer meanwhile
/// (`Surface::keep_deadline`), which pauses the ticker once nothing is
/// left.
pub(crate) struct Ticker {
    shared: Arc<TickerShared>,
    /// The UI thread sets the next slot before releasing the pending tick.
    cadence: Cell<Option<Cadence>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Ticker {
    /// A running ticker for `hwnd` (`None` without a window).
    pub(crate) fn start(hwnd: HWND) -> Option<Ticker> {
        if hwnd.is_invalid() {
            return None;
        }
        let shared = Arc::new(TickerShared {
            hwnd: hwnd.0 as isize,
            running: AtomicBool::new(true),
            not_before: AtomicU64::new(0),
            epoch: std::time::Instant::now(),
            pending: AtomicBool::new(false),
            quit: AtomicBool::new(false),
        });
        let s = shared.clone();
        let thread = std::thread::Builder::new()
            .name("nsh-ticker".into())
            .spawn(move || {
                while !s.quit.load(Ordering::Acquire) {
                    if !s.running.load(Ordering::Acquire) {
                        std::thread::park();
                        continue;
                    }
                    // SAFETY: plain call; fails when nothing composes (a
                    // locked or remote session).
                    if unsafe { DwmFlush() }.is_err() {
                        // No ticks at a rate of its own: that would be a
                        // second clock beside the compositor's. Dropping
                        // the ticker wakes it at once.
                        std::thread::park_timeout(COMPOSITION_RETRY);
                        continue;
                    }
                    // Read the limit after the UI thread released the last
                    // tick. Keep waiting on DWM even at a low rate: new input
                    // can ask for the very next composition.
                    if s.pending.load(Ordering::Acquire) || !s.due() {
                        continue;
                    }
                    s.pending.store(true, Ordering::Release);
                    // SAFETY: posting is thread-safe.
                    let posted = unsafe {
                        PostMessageW(
                            Some(HWND(s.hwnd as *mut _)),
                            WM_NSH_TICK,
                            WPARAM(0),
                            LPARAM(0),
                        )
                    };
                    if posted.is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Ticker {
            shared,
            cadence: Cell::new(None),
            thread: Some(thread),
        })
    }

    /// New frame demand must not wait behind a slow animation.
    pub(crate) fn uncap(&self) {
        if self.cadence.take().is_some() {
            self.shared.not_before.store(0, Ordering::Release);
        }
    }

    /// Whether the test driver's fallback may give a frame without DWM.
    pub(crate) fn due(&self) -> bool {
        self.shared.due()
    }

    /// The posted tick was handled. A finite animation may need its last
    /// frame before the next slot, even at a very low rate.
    pub(crate) fn ticked(&self, limit: Option<(f32, Option<f64>)>) {
        if let Some((hz, remaining)) = limit {
            let now = self.shared.epoch.elapsed().as_secs_f64();
            let slot = Cadence::advance(self.cadence.get(), hz, now);
            self.cadence.set(Some(slot));
            let at = slot.not_before(remaining.map(|left| now + left));
            self.shared.not_before.store(at, Ordering::Release);
        } else {
            self.uncap();
        }
        self.shared.pending.store(false, Ordering::Release);
    }

    /// A tick is posted and not handled yet, for tests.
    #[cfg(test)]
    pub(crate) fn posted_for_test(&self) {
        self.shared.pending.store(true, Ordering::Release);
    }

    /// Whether the posted tick is not handled yet, for tests.
    #[cfg(test)]
    pub(crate) fn pending_for_test(&self) -> bool {
        self.shared.pending.load(Ordering::Acquire)
    }

    /// Whether the ticker is currently active (not paused), for tests.
    #[cfg(test)]
    pub(crate) fn running_for_test(&self) -> bool {
        self.shared.running.load(Ordering::Acquire)
    }

    /// No frames are wanted until [`Ticker::resume`].
    pub(crate) fn pause(&self) {
        self.uncap();
        self.shared.pending.store(false, Ordering::Release);
        self.shared.running.store(false, Ordering::Release);
    }

    /// Frames are wanted again.
    pub(crate) fn resume(&self) {
        if !self.shared.running.swap(true, Ordering::AcqRel)
            && let Some(t) = &self.thread
        {
            t.thread().unpark();
        }
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

/// The root node of the window `hwnd` is: one of the app's own, or the
/// surface's own top-level window (`ROOT_ID`); none for an embedded one.
pub(crate) fn root_id(hwnd: HWND) -> Option<NodeId> {
    let data = data(hwnd)?;
    data.window.or(data.top_level.then_some(ROOT_ID))
}

/// The surface window `hwnd` (its own or one of the app's own) is of
/// (other modules' window procedures, tests, the test agent).
#[allow(dead_code)]
pub(crate) fn surface_of(hwnd: HWND) -> Option<Rc<Surface>> {
    data(hwnd).and_then(|d| d.surface.upgrade())
}

/// Keeps a value alive as long as the thread (tests and the app keep
/// their views here).
#[allow(dead_code)]
pub(crate) fn keep<T: 'static>(value: T) {
    thread_local! {
        static KEPT: RefCell<Vec<Box<dyn std::any::Any>>> = RefCell::default();
    }
    KEPT.with(|k| k.borrow_mut().push(Box::new(value)));
}

fn activation_active(wparam: WPARAM) -> bool {
    (wparam.0 & 0xffff) != WA_INACTIVE as usize && ((wparam.0 >> 16) & 0xffff) == 0
}

#[cfg(test)]
pub(crate) fn test_child(parent: HWND) -> HWND {
    // SAFETY: the parent belongs to this test thread and owns the child.
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!(""),
            WS_CHILD,
            0,
            0,
            10,
            10,
            Some(parent),
            None,
            None,
            None,
        )
        .unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Any process of the session can post the dispatcher's message: it
    /// carries nothing, so one with a made-up address runs only what waits.
    #[test]
    fn a_foreign_dispatch_message_is_harmless() {
        let ui = UiThread::current();
        let dispatcher = HWND(ui.0 as *mut _);
        let forged = [0, 1, 8, isize::MAX];
        for address in forged {
            // SAFETY: sends to this thread's own dispatcher.
            unsafe { SendMessageW(dispatcher, WM_NSH_CALL, None, Some(LPARAM(address))) };
        }
        let ran = Arc::new(Mutex::new(Vec::new()));
        for n in 0..3 {
            let ran = ran.clone();
            ui.invoke(move || ran.lock().unwrap().push(n));
        }
        // SAFETY: as above.
        unsafe { SendMessageW(dispatcher, WM_NSH_CALL, None, Some(LPARAM(1))) };
        assert_eq!(*ran.lock().unwrap(), [0]);
        let mut message = MSG::default();
        // SAFETY: this thread's own messages.
        while unsafe {
            PeekMessageW(
                &mut message,
                Some(dispatcher),
                WM_NSH_CALL,
                WM_NSH_CALL,
                PM_REMOVE,
            )
        }
        .as_bool()
        {
            // SAFETY: as above.
            unsafe { DispatchMessageW(&message) };
        }
        assert_eq!(*ran.lock().unwrap(), [0, 1, 2]);
    }

    #[test]
    fn capped_slots_keep_the_requested_average_without_catching_up() {
        for display in [60_i32, 120, 144] {
            for hz in [10, 24, 30, 60, 144, 240] {
                let mut slot: Option<Cadence> = None;
                let mut ticks = 0;
                for i in 0..display * 10 {
                    let now = f64::from(i) / f64::from(display);
                    if slot.is_none_or(|s| nanos(now) >= s.not_before(None)) {
                        slot = Some(Cadence::advance(slot, hz as f32, now));
                        ticks += 1;
                    }
                }
                assert!(
                    (ticks - 10 * hz.min(display)).abs() <= 1,
                    "{display} Hz at {hz}: {ticks}"
                );
            }
        }
        let slot = Cadence::advance(None, 10.0, 0.9);
        assert_eq!(slot.not_before(Some(0.95)), 950_000_000);
        assert_eq!(Cadence::advance(Some(slot), 10.0, 0.95).next, 1.0);
        assert_eq!(Cadence::advance(Some(slot), 10.0, 2.0).next, 2.1);
        assert_eq!(Cadence::advance(Some(slot), 20.0, 0.95).next, 1.0);
    }

    fn apply(surface: &Rc<Surface>, items: &[nsh_core::MountItem]) {
        for item in items {
            surface.mounter.borrow_mut().apply(surface, item);
        }
    }

    thread_local! {
        /// What the test's windows heard: window, message, `wparam` and
        /// `lparam` (the root's own procedure records too).
        static HEARD: RefCell<Vec<(isize, u32, usize, isize)>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "system" fn recording_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if matches!(msg, WM_ACTIVATEAPP | WM_NSH_ROOT | WM_POWERBROADCAST) {
            HEARD.with(|h| {
                h.borrow_mut()
                    .push((hwnd.0 as isize, msg, wparam.0, lparam.0))
            });
        }
        // SAFETY: default handling.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    #[test]
    fn launcher_modifier_messages_resample_both_sides_and_clear_on_blur_or_hide() {
        use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LCONTROL, VK_RCONTROL, VK_RMENU};
        let sample = |msg, key, focused, keys: &[VIRTUAL_KEY]| {
            observed_modifiers(msg, key, || focused, |vk| keys.contains(&vk))
        };
        let ctrl = Some(Modifiers {
            ctrl: true,
            ..Default::default()
        });
        let none = Some(Modifiers::default());
        let key = usize::from(VK_CONTROL.0);
        assert_eq!(sample(WM_SETFOCUS, 0, true, &[VK_LCONTROL]), ctrl);
        assert_eq!(
            sample(WM_KEYDOWN, key, true, &[VK_LCONTROL, VK_RCONTROL]),
            ctrl
        );
        assert_eq!(sample(WM_KEYUP, key, true, &[VK_RCONTROL]), ctrl);
        assert_eq!(sample(WM_KEYUP, key, true, &[]), none);
        assert_eq!(sample(WM_KILLFOCUS, 0, false, &[VK_RCONTROL]), none);
        assert_eq!(sample(WM_SHOWWINDOW, 0, false, &[VK_RCONTROL]), none);
        assert_eq!(sample(WM_KEYDOWN, key, false, &[VK_LCONTROL]), None);
        for msg in [WM_CANCELMODE, WM_ENTERMENULOOP, WM_DESTROY] {
            assert_eq!(sample(msg, 0, true, &[VK_CONTROL]), none);
        }
        assert_eq!(sample(WM_ACTIVATE, 1 << 16, true, &[VK_CONTROL]), none);
        assert_eq!(sample(WM_ACTIVATE, 1, true, &[]), None);
        assert_eq!(sample(WM_EXITMENULOOP, 0, true, &[VK_CONTROL]), ctrl);
        assert_eq!(sample(WM_EXITMENULOOP, 0, false, &[VK_CONTROL]), None);
        assert_eq!(sample(WM_SETFOCUS, 0, false, &[VK_CONTROL]), none);
        assert_eq!(sample(WM_SHOWWINDOW, 1, true, &[]), None);
        assert_eq!(sample(WM_KEYDOWN, 0x41, true, &[VK_CONTROL]), None);
        assert_eq!(sample(WM_NSH_KEYDOWN, key, true, &[VK_CONTROL]), ctrl);
        let altgr = sample(WM_KEYDOWN, key, true, &[VK_LCONTROL, VK_RMENU]).unwrap();
        assert!(altgr.ctrl && altgr.alt);
    }

    #[test]
    fn an_embedded_window_hears_its_root_window() {
        // SAFETY: a class registered and two windows made on this thread,
        // never shown, destroyed at the end.
        unsafe {
            let class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(recording_proc),
                hInstance: instance(),
                lpszClassName: w!("NshTestEmbedding"),
                ..Default::default()
            };
            RegisterClassExW(&class);
            let make = |style, parent| {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("NshTestEmbedding"),
                    w!(""),
                    style,
                    0,
                    0,
                    100,
                    100,
                    parent,
                    None,
                    Some(instance()),
                    None,
                )
                .unwrap()
            };
            let root = make(WS_OVERLAPPEDWINDOW, None);
            let child = make(WS_CHILD, Some(root));
            assert_eq!(observe_root(child), Some(root));
            // What the child heard. The desktop may send activations of its
            // own: the test's carry a thread no app has (`WM_ACTIVATEAPP`'s
            // `lparam`).
            const MARK: isize = 0x004E_5348;
            let id = child.0 as isize;
            let ours = |heard: &[(isize, u32, usize, isize)]| -> Vec<usize> {
                heard
                    .iter()
                    .filter(|h| h.0 == id && h.1 == WM_ACTIVATEAPP && h.3 == MARK)
                    .map(|h| h.2)
                    .collect()
            };
            let moved = |heard: &[(isize, u32, usize, isize)]| {
                heard.iter().any(|h| h.0 == id && h.1 == WM_NSH_ROOT)
            };
            let resize = |width, height| {
                SetWindowPos(
                    root,
                    None,
                    0,
                    0,
                    width,
                    height,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
                .unwrap()
            };
            // The app activated, then another app.
            SendMessageW(root, WM_ACTIVATEAPP, Some(WPARAM(1)), Some(LPARAM(MARK)));
            SendMessageW(root, WM_ACTIVATEAPP, Some(WPARAM(0)), Some(LPARAM(MARK)));
            let heard = HEARD.with(|h| h.take());
            assert_eq!(ours(&heard), [1, 0], "{heard:?}");
            // The system woke from sleep.
            SendMessageW(
                root,
                WM_POWERBROADCAST,
                Some(WPARAM(PBT_APMRESUMEAUTOMATIC as usize)),
                Some(LPARAM(0)),
            );
            let heard = HEARD.with(|h| h.take());
            assert!(
                heard.iter().any(|h| h.0 == id
                    && h.1 == WM_POWERBROADCAST
                    && h.2 == PBT_APMRESUMEAUTOMATIC as usize),
                "{heard:?}"
            );
            // Its position changed, as when it is minimized, hidden or
            // restored.
            resize(200, 150);
            let heard = HEARD.with(|h| h.take());
            assert!(moved(&heard), "{heard:?}");
            // Once it stops observing, neither reaches it.
            unobserve_root(root, child);
            SendMessageW(root, WM_ACTIVATEAPP, Some(WPARAM(1)), Some(LPARAM(MARK)));
            resize(300, 200);
            let heard = HEARD.with(|h| h.take());
            assert!(ours(&heard).is_empty() && !moved(&heard), "{heard:?}");
            DestroyWindow(root).unwrap();
        }
    }

    /// Asks once, while it is drawn, for the window to be drawn again, as a
    /// web view that leaves does. Counts its frames.
    struct AsksOnce {
        surface: std::rc::Weak<Surface>,
        armed: Cell<bool>,
        drawn: Cell<u32>,
    }

    impl crate::view::Hosted for AsksOnce {
        fn draw(&self, _cx: &mut crate::render::DrawCx<'_>, _size: (f32, f32)) {
            self.drawn.set(self.drawn.get() + 1);
            if self.armed.replace(false)
                && let Some(surface) = self.surface.upgrade()
            {
                surface.invalidate();
            }
        }
    }

    fn pump_for(ms: u64) {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        let mut msg = MSG::default();
        while std::time::Instant::now() < until {
            // SAFETY: the test thread's own queue.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// Posts a key down for `hwnd` with `vk` and `scan`, as the system
    /// would.
    fn post_key(hwnd: HWND, vk: u16, scan: usize) {
        // SAFETY: posting to a window of this thread; repeat count 1 and
        // the scan code.
        unsafe {
            PostMessageW(
                Some(hwnd),
                WM_KEYDOWN,
                WPARAM(vk as usize),
                LPARAM((1 | (scan << 16)) as isize),
            )
            .unwrap();
        }
    }

    /// The next message of `hwnd`, as the caller's loop gets it (the thread
    /// hook runs on it).
    fn next_message(hwnd: HWND) -> Option<MSG> {
        let mut msg = MSG::default();
        // SAFETY: a removal from this thread's queue.
        unsafe { PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE) }
            .as_bool()
            .then_some(msg)
    }

    /// Whether a `WM_CHAR` waits in `hwnd`'s queue.
    fn char_queued(hwnd: HWND) -> bool {
        let mut msg = MSG::default();
        // SAFETY: a look at this thread's queue (no removal).
        unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_CHAR, WM_CHAR, PM_NOREMOVE).as_bool() }
    }

    /// `TranslateMessage` and `DispatchMessage` for `msg`, as the message
    /// loop does them; whether it made a character message.
    fn translate_and_dispatch(msg: &MSG) -> bool {
        // SAFETY: a message this test made for a window of this thread.
        let translated = unsafe { TranslateMessage(msg).as_bool() };
        // SAFETY: as above.
        unsafe { DispatchMessageW(msg) };
        translated
    }

    /// Dispatch what is already queued for `hwnd`, so a test's posted
    /// messages are what it looks at.
    fn drain_messages(hwnd: HWND) {
        while let Some(msg) = next_message(hwnd) {
            let _ = translate_and_dispatch(&msg);
        }
    }

    /// Drain one `WM_CHAR`.
    fn drain_char(hwnd: HWND) {
        let mut msg = MSG::default();
        // SAFETY: a removal from this thread's queue.
        unsafe {
            let _ = PeekMessageW(&mut msg, Some(hwnd), WM_CHAR, WM_CHAR, PM_REMOVE);
        }
    }

    /// A capture takes its key out of translation: the thread hook gives
    /// the window procedure a private key down, `TranslateMessage` makes no
    /// `WM_CHAR`, and an uncaptured key still types.
    #[test]
    fn a_captured_key_is_never_translated() {
        use nsh_core::{KeyCapture, MountItem, ROOT_ID, ViewKind};

        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, 200.0, 150.0);
        let hwnd = create(&surface, "NSH key capture test", (200, 150), None, false).unwrap();
        apply(
            &surface,
            &[
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::Frame {
                    id: 2,
                    frame: crate::geom::rect(0.0, 0.0, 100.0, 40.0),
                },
            ],
        );
        let view = surface.view(2).expect("the view");
        let set_capture = |capture: KeyCapture| {
            let mut props: nsh_core::ViewProps = (*view.state().props).clone();
            props.focusable = Some(true);
            props.key_capture = capture;
            apply(
                &surface,
                &[MountItem::ViewProps {
                    id: 2,
                    props: Box::new(props),
                }],
            );
        };
        set_capture(KeyCapture::All);
        assert!(crate::keyboard::focus_control(&surface, &view));
        drain_messages(hwnd);
        // The hook changed the key down before the caller translated it.
        post_key(hwnd, 0x41, 0x1E);
        let down = next_message(hwnd).expect("the key down");
        assert_eq!(down.message, WM_NSH_KEYDOWN, "the capture took its text");
        assert!(
            !translate_and_dispatch(&down),
            "a private key down is not translated"
        );
        assert!(!char_queued(hwnd), "a captured key types nothing");
        // A key no capture takes translates and types as usual.
        set_capture(KeyCapture::None);
        post_key(hwnd, 0x42, 0x30);
        let down = next_message(hwnd).expect("the key down");
        assert_eq!(down.message, WM_KEYDOWN);
        assert!(
            translate_and_dispatch(&down),
            "the key translates to a character"
        );
        assert!(char_queued(hwnd), "an uncaptured key still types");
        drain_char(hwnd);
        // A captured key that types nothing is taken out too, and leaves
        // nothing behind for the next key.
        set_capture(KeyCapture::All);
        post_key(hwnd, 0x25, 0x4B);
        let down = next_message(hwnd).expect("the key down");
        assert_eq!(down.message, WM_NSH_KEYDOWN);
        let _ = translate_and_dispatch(&down);
        assert!(!char_queued(hwnd));
        set_capture(KeyCapture::None);
        post_key(hwnd, 0x43, 0x2E);
        let down = next_message(hwnd).expect("the key down");
        assert!(
            translate_and_dispatch(&down),
            "the key translates to a character"
        );
        assert!(char_queued(hwnd), "the next key's character is untouched");
        drain_char(hwnd);
        // SAFETY: the test's own window.
        unsafe { DestroyWindow(hwnd).unwrap() };
    }

    /// A captured key down does not touch the queue: a character posted
    /// around it keeps its place before a later engine/focus message and a
    /// later key, and no characters are made for either key.
    #[test]
    fn a_captured_key_keeps_queued_messages_in_place() {
        use nsh_core::{KeyCapture, MountItem, ROOT_ID, ViewKind};

        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, 200.0, 150.0);
        let hwnd = create(&surface, "NSH key order test", (200, 150), None, false).unwrap();
        apply(
            &surface,
            &[
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::Frame {
                    id: 2,
                    frame: crate::geom::rect(0.0, 0.0, 100.0, 40.0),
                },
            ],
        );
        let view = surface.view(2).expect("the view");
        let mut props: nsh_core::ViewProps = (*view.state().props).clone();
        props.focusable = Some(true);
        props.key_capture = KeyCapture::All;
        apply(
            &surface,
            &[MountItem::ViewProps {
                id: 2,
                props: Box::new(props),
            }],
        );
        assert!(crate::keyboard::focus_control(&surface, &view));
        drain_messages(hwnd);
        // The key, then a character and a wake (an engine/focus update)
        // queued around it, then a later key.
        post_key(hwnd, 0x44, 0x20);
        // SAFETY: posting to a window of this thread.
        unsafe {
            PostMessageW(Some(hwnd), WM_CHAR, WPARAM('x' as usize), LPARAM(0)).unwrap();
            PostMessageW(Some(hwnd), WM_NSH_WAKE, WPARAM(0), LPARAM(0)).unwrap();
        }
        post_key(hwnd, 0x42, 0x30);
        let down = next_message(hwnd).expect("the captured key");
        assert_eq!(down.message, WM_NSH_KEYDOWN);
        assert!(!translate_and_dispatch(&down));
        // The queued character is still next, ahead of the wake and the
        // later key, exactly where it was posted.
        let character = next_message(hwnd).expect("the queued character");
        assert_eq!(character.message, WM_CHAR);
        assert_eq!(character.wParam.0, 'x' as usize);
        let _ = translate_and_dispatch(&character);
        let wake = next_message(hwnd).expect("the wake");
        assert_eq!(wake.message, WM_NSH_WAKE);
        let _ = translate_and_dispatch(&wake);
        let later = next_message(hwnd).expect("the later key");
        assert_eq!(later.message, WM_NSH_KEYDOWN);
        assert!(!translate_and_dispatch(&later));
        assert!(!char_queued(hwnd), "neither captured key made a character");
        // SAFETY: the test's own window.
        unsafe { DestroyWindow(hwnd).unwrap() };
    }

    #[test]
    fn bindings_use_the_character_of_the_window_that_received_the_key() {
        use nsh_core::keymap::{KeyBinding, Keymap, Keystroke, When};
        use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;

        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let a = crate::app_window::tests::open_test_window(surface, 7, None);
        let b = crate::app_window::tests::open_test_window(surface, 8, None);
        let binding = KeyBinding::new(
            1,
            Keystroke::parse_with("a", false).unwrap(),
            When::Always,
            false,
        )
        .in_window(7);
        for table in [
            Keymap::new(vec![binding]),
            Keymap::new(vec![]).with_typed(vec![binding]),
        ] {
            crate::keymap::set(surface, Arc::new(table));
            // SAFETY: both windows belong to this thread.
            let _ = unsafe { SetFocus(Some(a)) };
            drain_messages(a);
            drain_messages(b);
            post_key(a, 0x41, 0x1E);
            let down = next_message(a).unwrap();
            assert_eq!(down.message, WM_KEYDOWN);
            // SAFETY: the message and both windows belong to this test thread.
            unsafe {
                let _ = TranslateMessage(&down);
                assert!(char_queued(a));
                let _ = SetFocus(Some(b));
                assert_eq!(GetFocus(), b);
                // B's character cannot fire A's typed binding or be removed by it.
                PostMessageW(Some(b), WM_CHAR, WPARAM(13), LPARAM(1)).unwrap();
                DispatchMessageW(&down);
            }
            assert!(!char_queued(a), "A's binding consumes its character");
            assert!(char_queued(b), "B keeps its character");
            drain_char(b);
        }
        crate::app_window::close_all(surface);
        // SAFETY: this test's own host.
        unsafe { DestroyWindow(app.hwnd()).unwrap() };
    }

    /// A private, untranslated captured key down consumed by an app
    /// binding never scavenges a character it did not make: one posted
    /// after translation would have run and before the dispatch stays.
    #[test]
    fn a_binding_consuming_an_untranslated_key_keeps_an_unrelated_character() {
        use nsh_core::{
            KeyCapture, MountItem, ROOT_ID, ViewKind,
            keymap::{KeyBinding, Keymap, Keystroke, When},
        };

        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, 200.0, 150.0);
        let hwnd = create(
            &surface,
            "NSH key capture binding test",
            (200, 150),
            None,
            false,
        )
        .unwrap();
        apply(
            &surface,
            &[
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::Frame {
                    id: 2,
                    frame: crate::geom::rect(0.0, 0.0, 100.0, 40.0),
                },
            ],
        );
        let view = surface.view(2).expect("the view");
        let set_capture = |capture: KeyCapture| {
            let mut props: nsh_core::ViewProps = (*view.state().props).clone();
            props.focusable = Some(true);
            props.key_capture = capture;
            apply(
                &surface,
                &[MountItem::ViewProps {
                    id: 2,
                    props: Box::new(props),
                }],
            );
        };
        set_capture(KeyCapture::All);
        assert!(crate::keyboard::focus_control(&surface, &view));
        // A consuming binding of the same key, as an app's keymap has.
        let binding = KeyBinding::new(
            1,
            Keystroke::parse_with("a", false).expect("a stroke"),
            When::Always,
            false,
        );
        apply(
            &surface,
            &[MountItem::Keymap(std::sync::Arc::new(Keymap::new(vec![
                binding,
            ])))],
        );
        drain_messages(hwnd);
        post_key(hwnd, 0x41, 0x1E);
        let down = next_message(hwnd).expect("the key down");
        assert_eq!(down.message, WM_NSH_KEYDOWN, "the capture took its text");
        // The capture rule is gone before dispatch: the app's binding takes
        // the (still untranslated) key, and a character posted after the
        // translation would have run is not its.
        set_capture(KeyCapture::None);
        // SAFETY: posting to a window of this thread.
        unsafe {
            PostMessageW(Some(hwnd), WM_CHAR, WPARAM('x' as usize), LPARAM(0)).unwrap();
        }
        assert!(
            !translate_and_dispatch(&down),
            "a private key down is not translated"
        );
        // The binding consumed the key (no fallback translation made it
        // type), and the unrelated character is still there, first.
        let character = next_message(hwnd).expect("the unrelated character");
        assert_eq!(character.message, WM_CHAR);
        assert_eq!(character.wParam.0, 'x' as usize);
        let _ = translate_and_dispatch(&character);
        assert!(
            !char_queued(hwnd),
            "the consumed key made no character, and none was taken"
        );
        // SAFETY: the test's own window.
        unsafe { DestroyWindow(hwnd).unwrap() };
    }

    /// A secure text field (`secureTextEntry`) keeps the keys that type into
    /// it — characters, Space, Backspace and AltGr characters — from the app's
    /// keymap, even for `when: "always"` consuming and pass-through bindings
    /// (nsh#6800). Shortcuts (`mod+k`, non-typing `ctrl+alt+k`) and non-typing
    /// keys (`Escape`) keep their bindings, and the same `when: "always"`
    /// bindings fire in a normal field or once focus leaves the field.
    #[test]
    fn a_secure_field_keeps_its_typed_keys_from_app_shortcuts() {
        use nsh_core::{
            EventKind, EventPayload, InputConfig, MountItem, PayloadValue, ROOT_ID, ViewKind,
            keymap::{KeyBinding, Keymap, Keystroke, When},
            platform::Os,
        };
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardState, SetKeyboardState};

        struct KeyboardGuard([u8; 256]);
        impl Drop for KeyboardGuard {
            fn drop(&mut self) {
                // SAFETY: restores this thread's keyboard state.
                let _ = unsafe { SetKeyboardState(&self.0) };
            }
        }

        let mut saved = [0u8; 256];
        // SAFETY: a 256-byte buffer for this thread's keyboard state.
        let _guard = unsafe { GetKeyboardState(&mut saved) }
            .ok()
            .map(|()| KeyboardGuard(saved));
        let set_keys = |vks: &[u16]| -> bool {
            let mut state = [0u8; 256];
            for &vk in vks {
                state[vk as usize] = 0x80;
            }
            // SAFETY: a 256-byte buffer for this thread's keyboard state.
            unsafe { SetKeyboardState(&state) }.is_ok()
        };
        let _ = set_keys(&[]);

        let surface = Surface::new(Default::default());
        surface.record_events();
        surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, 240.0, 160.0);
        let hwnd = create(&surface, "NSH secure keymap test", (240, 160), None, false).unwrap();

        let mount_input = |id: NodeId, secure: bool| {
            let cfg = InputConfig {
                secure,
                ..Default::default()
            };
            apply(
                &surface,
                &[
                    MountItem::Create {
                        id,
                        kind: ViewKind::Input,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: id,
                        before: None,
                    },
                    MountItem::Frame {
                        id,
                        frame: crate::geom::rect(0.0, 0.0, 200.0, 40.0),
                    },
                    MountItem::Input {
                        id,
                        config: Box::new(cfg),
                    },
                    MountItem::InputContent {
                        id,
                        content: crate::geom::rect(0.0, 0.0, 200.0, 40.0),
                    },
                ],
            );
        };
        mount_input(2, true);
        mount_input(3, false);
        let secure_view = surface.view(2).expect("secure input");
        let plain_view = surface.view(3).expect("plain input");

        let bind = |id: u32, key: &str, pass_through: bool| {
            KeyBinding::new(
                id,
                Keystroke::parse(key, Os::Windows).expect("binding stroke"),
                When::Always,
                false,
            )
            .passing_through(pass_through)
        };
        apply(
            &surface,
            &[MountItem::Keymap(Arc::new(Keymap::new(vec![
                bind(1, "q", false),
                bind(2, "w", true),
                bind(3, "backspace", false),
                bind(4, "space", false),
                bind(5, "mod+k", false),
                bind(6, "escape", false),
                bind(7, "ctrl+alt+k", false),
                bind(8, "ctrl+alt+q", false),
            ])))],
        );

        let press = |vk: u16, scan: usize| {
            post_key(hwnd, vk, scan);
            drain_messages(hwnd);
        };
        let commands = || -> Vec<u32> {
            surface
                .take_events()
                .into_iter()
                .filter_map(|(_, kind, payload)| match (kind, payload) {
                    (EventKind::KeyCommand, EventPayload::Value(PayloadValue::Number(id))) => {
                        Some(id as u32)
                    }
                    _ => None,
                })
                .collect()
        };

        // 1. Focus inside the secure field: typed keys go to the field and
        //    no binding fires, neither consuming nor pass-through.
        crate::text_input::focus(&secure_view);
        drain_messages(hwnd);
        surface.take_events();
        for (vk, scan) in [
            (0x41, 0x1E), // a
            (0x51, 0x10), // q (consuming always binding)
            (0x57, 0x11), // w (pass-through always binding)
            (0x53, 0x1F), // s
            (0x20, 0x39), // Space (consuming always binding)
            (0x58, 0x2D), // x
            (0x08, 0x0E), // Backspace (consuming always binding)
        ] {
            press(vk, scan);
        }
        assert_eq!(
            crate::text_input::text_for_test(&secure_view),
            "aqws ",
            "the secure field gets every typed character, Space and Backspace"
        );
        assert!(
            commands().is_empty(),
            "no always binding (consuming or pass-through) may fire on typed password keys"
        );

        // Non-typing keys (Escape) keep their bindings in a secure field.
        press(0x1B, 0x01);
        assert_eq!(commands(), [6], "Escape keeps its binding");

        // Ctrl shortcuts and non-typing Ctrl+Alt shortcuts keep their bindings,
        // while a Ctrl+Alt key that queues a typed character (AltGr) stays in
        // the secure field.
        if set_keys(&[VK_CONTROL.0]) {
            press(0x4B, 0x25);
            assert_eq!(commands(), [5], "mod+k fires in a secure field");
        }
        if set_keys(&[VK_CONTROL.0, VK_MENU.0]) {
            press(0x4B, 0x25);
            assert_eq!(
                commands(),
                [7],
                "a non-typing ctrl+alt+k shortcut fires in a secure field"
            );

            // Simulate AltGr+Q producing '@' via WM_CHAR: the ctrl+alt+q
            // binding must stay silent and the field receives '@'.
            post_key(hwnd, 0x51, 0x10);
            let down = next_message(hwnd).expect("ctrl+alt+q key down");
            // SAFETY: translating and dispatching the test's own message.
            unsafe {
                let _ = TranslateMessage(&down);
                if !char_queued(hwnd) {
                    PostMessageW(Some(hwnd), WM_CHAR, WPARAM('@' as usize), LPARAM(1)).unwrap();
                }
                DispatchMessageW(&down);
            }
            drain_messages(hwnd);
            assert!(
                commands().is_empty(),
                "an AltGr character must not fire its ctrl+alt binding in a secure field"
            );
            assert_eq!(
                crate::text_input::text_for_test(&secure_view),
                "aqws @",
                "the secure field receives the AltGr character"
            );
        }
        let _ = set_keys(&[]);

        // 2. In a normal (non-secure) text field, when: "always" bindings fire
        //    as before: consuming ones swallow their keys, pass-through ones
        //    fire and let the character through.
        crate::text_input::focus(&plain_view);
        drain_messages(hwnd);
        surface.take_events();
        press(0x51, 0x10); // q
        press(0x57, 0x11); // w
        press(0x20, 0x39); // Space
        press(0x08, 0x0E); // Backspace
        assert_eq!(
            commands(),
            [1, 2, 4, 3],
            "always bindings fire in a normal text field"
        );
        assert_eq!(
            crate::text_input::text_for_test(&plain_view),
            "w",
            "pass-through w still types while consuming bindings take q, Space and Backspace"
        );

        // 3. Outside any text field, the bindings fire as before.
        crate::text_input::blur(&plain_view);
        drain_messages(hwnd);
        surface.take_events();
        press(0x51, 0x10); // q
        press(0x57, 0x11); // w
        assert_eq!(commands(), [1, 2], "bindings fire outside text fields");

        crate::text_input::stopped(&surface);
        // SAFETY: the test's own window.
        unsafe { DestroyWindow(hwnd).unwrap() };
    }

    #[test]
    fn a_paint_asked_for_while_drawing_comes() {
        if crate::gfx::get().is_err() {
            return;
        }
        let surface = Surface::new(Default::default());
        let hwnd = create(&surface, "NSH paint test", (200, 150), None, false).unwrap();
        let asks = Rc::new(AsksOnce {
            surface: Rc::downgrade(&surface),
            armed: Cell::new(false),
            drawn: Cell::new(0),
        });
        let item: Rc<dyn crate::view::Hosted> = asks.clone();
        surface
            .root
            .set_native(&item, crate::geom::rect(0.0, 0.0, 50.0, 50.0));
        // SAFETY: plain calls on the test's window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        pump_for(200);
        let before = asks.drawn.get();
        asks.armed.set(true);
        // SAFETY: as above.
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
            let _ = UpdateWindow(hwnd);
        }
        assert_eq!(asks.drawn.get() - before, 1, "drawn by the WM_PAINT");
        pump_for(200);
        let after = asks.drawn.get() - before;
        // SAFETY: as above.
        unsafe { DestroyWindow(hwnd).unwrap() };
        assert!(after >= 2, "the frame asked for while drawing never came");
    }

    #[test]
    fn minimized_activation_does_not_report_foreground() {
        assert!(activation_active(WPARAM(WA_ACTIVE as usize)));
        assert!(!activation_active(WPARAM(WA_INACTIVE as usize)));
        assert!(!activation_active(WPARAM((1 << 16) | WA_ACTIVE as usize)));
        assert!(!activation_active(WPARAM(
            (1 << 16) | WA_CLICKACTIVE as usize
        )));
    }

    #[test]
    fn click_count_only_continues_for_the_same_button_within_the_interval() {
        let left = button_of(WM_LBUTTONDOWN, WPARAM(0));
        for (msg, elapsed, expected) in [
            (WM_MBUTTONDOWN, 1, 1),
            (WM_RBUTTONDOWN, 1, 1),
            (WM_LBUTTONDOWN, 500, 2),
            (WM_LBUTTONDOWN, 501, 1),
        ] {
            let press = |last, button, time| next_press(last, button, time, (0, 0), 500, (2, 2));
            let first = press(None, button_of(msg, WPARAM(0)), 0);
            let second = press(Some(first), left, elapsed);
            assert_eq!(
                (first.count, second.count),
                (1, expected),
                "{msg:#x}, {elapsed} ms"
            );
        }
    }

    #[test]
    fn a_rechecked_move_keeps_the_buttons_held() {
        // Dragging with the left button across a drag region: the views
        // hear the move with the button still down.
        assert_eq!(
            region_pointer(Some((12.0, 8.0)), 0b1),
            (PointerKind::Move, 12.0, 8.0, 0b1, 1)
        );
        // The mask is the one presses build (`1 << button_of`), which is
        // what a mouse message's own keys decode to.
        let right = 1 << button_of(WM_RBUTTONDOWN, WPARAM(0));
        assert_eq!(right, held_buttons(WPARAM(0x2)));
        assert_eq!(region_pointer(Some((0.0, 0.0)), right).3, right);
        // No button held, and a leave, as before.
        assert_eq!(
            region_pointer(Some((1.0, 2.0)), 0),
            (PointerKind::Move, 1.0, 2.0, 0, 1)
        );
        assert_eq!(
            region_pointer(None, 0b1),
            (PointerKind::Leave, -1.0, -1.0, 0, 0)
        );
    }

    #[test]
    fn shrink_and_client_click_clear_stale_buttons_and_sizing() {
        struct DestroyOnDrop(HWND);
        impl Drop for DestroyOnDrop {
            fn drop(&mut self) {
                // SAFETY: destroys the test's own window even on panic.
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }

        let surface = Surface::new(Default::default());
        let hwnd = create(
            &surface,
            "NSH shrink mouse recovery test",
            (500, 400),
            None,
            false,
        )
        .unwrap();
        let _guard = DestroyOnDrop(hwnd);
        let d = data(hwnd).expect("window data");

        // WM_EXITSIZEMOVE clears stale sizing and uncaptured held buttons.
        d.shell.sizing.set(true);
        d.buttons.set(0b1);
        // SAFETY: sending messages to the test's own live window.
        unsafe {
            SendMessageW(hwnd, WM_EXITSIZEMOVE, None, None);
        }
        assert!(!d.shell.sizing.get());
        assert_eq!(d.buttons.get(), 0);

        // WM_SIZE clears stale uncaptured held buttons (e.g. maximize/restore).
        d.buttons.set(0b1);
        let size_lparam = LPARAM((400isize << 16) | 500isize);
        // SAFETY: sending messages to the test's own live window.
        unsafe {
            SendMessageW(
                hwnd,
                WM_SIZE,
                Some(WPARAM(SIZE_RESTORED as usize)),
                Some(size_lparam),
            );
        }
        assert_eq!(d.buttons.get(), 0);

        // Even if sizing got stuck again, a client press clears it so clicks succeed.
        d.shell.sizing.set(true);
        let click_lparam = LPARAM((50isize << 16) | 50isize);
        // SAFETY: sending messages to the test's own live window.
        unsafe {
            SendMessageW(hwnd, WM_LBUTTONDOWN, Some(WPARAM(0x1)), Some(click_lparam));
            SendMessageW(hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(click_lparam));
        }
        assert!(!d.shell.sizing.get());
        assert_eq!(d.buttons.get(), 0);
    }

    #[test]
    fn the_users_pointer_is_its_moves_buttons_wheels_and_touches() {
        // What the system sends a window under the resting pointer when the
        // windows above it change, with no motion.
        for msg in [WM_MOUSEMOVE, WM_MOUSELEAVE, WM_NCMOUSEMOVE, WM_NCMOUSELEAVE] {
            assert!(users_pointer(msg), "{msg:#x}");
        }
        // What the user does over the content.
        for msg in [
            WM_LBUTTONDOWN,
            WM_LBUTTONUP,
            WM_LBUTTONDBLCLK,
            WM_RBUTTONDOWN,
            WM_RBUTTONUP,
            WM_MBUTTONDOWN,
            WM_XBUTTONUP,
            WM_MOUSEWHEEL,
            WM_MOUSEHWHEEL,
            WM_POINTERENTER,
            WM_POINTERLEAVE,
            WM_POINTERDOWN,
            WM_POINTERUPDATE,
            WM_POINTERUP,
            WM_POINTERCAPTURECHANGED,
        ] {
            assert!(users_pointer(msg), "{msg:#x}");
        }
        // The frame's presses move, size and close the window; keys, the
        // cursor's shape and a lost capture are no pointer of the user's.
        for msg in [
            WM_NCLBUTTONDOWN,
            WM_NCLBUTTONUP,
            WM_NCLBUTTONDBLCLK,
            WM_NCHITTEST,
            WM_SETCURSOR,
            WM_CAPTURECHANGED,
            WM_KEYDOWN,
            WM_CHAR,
            WM_TIMER,
        ] {
            assert!(!users_pointer(msg), "{msg:#x}");
        }
    }

    #[test]
    fn swapped_buttons_are_held_as_the_messages_name_them() {
        // The physical left button of a left-handed mouse is the logical
        // right one: a drag with it holds the right button, as its
        // `WM_RBUTTONDOWN` and `MK_RBUTTON` say.
        let left = 1 << button_of(WM_LBUTTONDOWN, WPARAM(0));
        let right = 1 << button_of(WM_RBUTTONDOWN, WPARAM(0));
        assert_eq!(held_buttons(WPARAM(logical_keys(0x1, true))), right);
        assert_eq!(held_buttons(WPARAM(logical_keys(0x2, true))), left);
        assert_eq!(held_buttons(WPARAM(logical_keys(0x3, true))), left | right);
        // Unswapped, the physical buttons are the logical ones.
        assert_eq!(held_buttons(WPARAM(logical_keys(0x1, false))), left);
        assert_eq!(held_buttons(WPARAM(logical_keys(0x2, false))), right);
        // The middle and X buttons stay, swapped or not.
        for swapped in [false, true] {
            assert_eq!(logical_keys(0x70, swapped), 0x70);
            assert_eq!(
                logical_keys(0x11, swapped),
                if swapped { 0x12 } else { 0x11 }
            );
        }
        assert_eq!(logical_keys(0, true), 0);
    }

    #[test]
    fn the_virtual_keys_down_are_the_logical_buttons_held() {
        let only = |key: VIRTUAL_KEY| move |vk: VIRTUAL_KEY| vk == key;
        let left = 1 << button_of(WM_LBUTTONDOWN, WPARAM(0));
        let right = 1 << button_of(WM_RBUTTONDOWN, WPARAM(0));
        let middle = 1 << button_of(WM_MBUTTONDOWN, WPARAM(0));
        let held = |keys| held_buttons(WPARAM(keys));
        assert_eq!(held(mouse_keys(only(VK_LBUTTON), false)), left);
        assert_eq!(held(mouse_keys(only(VK_RBUTTON), false)), right);
        // A left-handed mouse: the physical left button is the logical
        // right one, as its messages say.
        assert_eq!(held(mouse_keys(only(VK_LBUTTON), true)), right);
        assert_eq!(held(mouse_keys(only(VK_RBUTTON), true)), left);
        assert_eq!(held(mouse_keys(only(VK_MBUTTON), true)), middle);
        assert_eq!(mouse_keys(only(VK_XBUTTON1), true), 0x20);
        assert_eq!(mouse_keys(only(VK_XBUTTON2), false), 0x40);
        assert_eq!(mouse_keys(|_| false, true), 0);
        assert_eq!(mouse_keys(|_| true, true), 0x73);
        // Keys that are no mouse buttons are never asked about.
        assert_eq!(mouse_keys(only(VK_SHIFT), false), 0);
    }

    #[test]
    fn held_buttons_number_the_buttons_as_presses_do() {
        assert_eq!(held_buttons(WPARAM(0)), 0);
        // MK_LBUTTON with MK_SHIFT and MK_CONTROL, which are no buttons.
        assert_eq!(held_buttons(WPARAM(0x1 | 0x4 | 0x8)), 0b1);
        // MK_RBUTTON, MK_MBUTTON, MK_XBUTTON1, MK_XBUTTON2.
        assert_eq!(held_buttons(WPARAM(0x2)), 0b10);
        assert_eq!(held_buttons(WPARAM(0x10)), 0b100);
        assert_eq!(held_buttons(WPARAM(0x20)), 0b1000);
        assert_eq!(held_buttons(WPARAM(0x40)), 0b1_0000);
    }

    unsafe extern "system" fn plain_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: default handling.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    /// A window the app did not make (the foreground window can be another
    /// app's) keeps what it likes in `GWLP_USERDATA`: it is never read as a
    /// `WindowData`, which crashed the test agent's typing on Windows on Arm.
    #[test]
    fn a_window_of_another_class_has_no_window_data() {
        // SAFETY: a class registered and a window made on this thread, never
        // shown, destroyed at the end; its user data is set and never read.
        unsafe {
            let class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(plain_proc),
                hInstance: instance(),
                lpszClassName: w!("NshTestForeign"),
                ..Default::default()
            };
            RegisterClassExW(&class);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("NshTestForeign"),
                w!(""),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                100,
                100,
                None,
                None,
                Some(instance()),
                None,
            )
            .unwrap();
            // An address nothing is mapped at, as another app's pointer is.
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0x0000_7FFF_FFFF_0000);
            assert!(surface_of(hwnd).is_none());
            assert_eq!(app_window_root(hwnd), None);
            assert!(shell(hwnd).is_none());
            DestroyWindow(hwnd).unwrap();
        }
        assert!(surface_of(HWND::default()).is_none());
    }

    #[test]
    fn shell_and_tracking_refs_survive_window_destroy() {
        let surface = Surface::new(Default::default());
        let hwnd = create(&surface, "NSH shell ref", (160, 120), None, false).unwrap();
        let shell_ref = shell(hwnd).expect("shell ref before destroy");
        let tracking_ref = tracking(hwnd).expect("tracking ref before destroy");
        // SAFETY: destroys the test's own window synchronously (`WM_NCDESTROY`).
        unsafe { DestroyWindow(hwnd).unwrap() };
        assert!(shell(hwnd).is_none());
        assert!(tracking(hwnd).is_none());
        // Both ref-counted guards keep `WindowData` alive safely after destroy.
        let _ = shell_ref.attrs();
        let _ = tracking_ref.get();
    }

    #[test]
    fn popup_message_counts_double_clicks() {
        let surface = Surface::new(Default::default());
        surface.record_events();
        let hwnd = create(&surface, "NSH popup dblclk", (160, 120), None, false).unwrap();
        surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, 160.0, 120.0);
        let button = crate::view::NshView::new(77, nsh_core::ViewKind::View);
        button.state_mut().frame = crate::geom::rect(0.0, 0.0, 160.0, 120.0);
        button
            .state_mut()
            .events
            .set(nsh_core::EventKind::Press, true);
        button.insert_before(&surface.root, None);

        let pressed = Cell::new(false);
        let last_press = Cell::new(None);
        let lparam = LPARAM((20 << 16) | 20);
        let send = |msg, wparam| {
            popup_message(
                &surface,
                PopupInput {
                    hwnd,
                    owner: hwnd,
                    root: ROOT_ID,
                    pressed: &pressed,
                    last_press: &last_press,
                },
                msg,
                wparam,
                lparam,
            )
        };
        assert!(send(WM_LBUTTONDOWN, WPARAM(1)).is_some());
        assert!(send(WM_LBUTTONUP, WPARAM(0)).is_some());
        assert!(send(WM_LBUTTONDBLCLK, WPARAM(1)).is_some());
        assert!(send(WM_LBUTTONUP, WPARAM(0)).is_some());

        let clicks: Vec<u32> = surface
            .take_events()
            .into_iter()
            .filter_map(|(id, kind, payload)| match (id, kind, payload) {
                (77, nsh_core::EventKind::Press, nsh_core::EventPayload::Press(p)) => {
                    Some(p.clicks)
                }
                _ => None,
            })
            .collect();
        assert_eq!(clicks, vec![1, 2]);
        // SAFETY: destroys the test's own window synchronously.
        unsafe { DestroyWindow(hwnd).unwrap() };
    }

    #[test]
    fn wm_activate_dismisses_popups_once_and_checks_host_ownership() {
        use nsh_core::desktop::DesktopCommand;
        use windows::Win32::UI::WindowsAndMessaging::WA_INACTIVE;

        let _ = crate::popup::take_press_beyond_for_test();
        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        // SAFETY: shows the host window without stealing focus so `popup::sync` opens popups.
        unsafe {
            let _ = ShowWindow(app.hwnd(), SW_SHOWNOACTIVATE);
        }
        let host_overlay = crate::view::NshView::new(78, nsh_core::ViewKind::View);
        host_overlay.state_mut().frame = crate::geom::rect(10.0, 10.0, 80.0, 40.0);
        host_overlay.state_mut().props.beyond_root = true;
        host_overlay.insert_before(&surface.root, None);

        let second_root = crate::view::NshView::new(79, nsh_core::ViewKind::Modal);
        second_root.insert_before(&surface.root, None);
        crate::app_window::command(
            &surface,
            second_root.id(),
            Some(&second_root),
            &DesktopCommand::OpenWindow(Default::default()),
        );
        let second_hwnd = crate::app_window::hwnd_of(&surface, second_root.id()).unwrap();
        // SAFETY: shows the secondary AppWindow without stealing focus.
        unsafe {
            let _ = ShowWindow(second_hwnd, SW_SHOWNOACTIVATE);
        }
        let second_overlay = crate::view::NshView::new(80, nsh_core::ViewKind::View);
        second_overlay.state_mut().frame = crate::geom::rect(10.0, 10.0, 80.0, 40.0);
        second_overlay.state_mut().props.beyond_root = true;
        second_overlay.insert_before(&second_root, None);

        crate::popup::sync(&surface);
        let host_popup = crate::popup::exposed(&surface, 78)
            .expect("host popup opened")
            .hwnd;
        let second_popup = crate::popup::exposed(&surface, 80)
            .expect("second popup opened")
            .hwnd;
        let _ = crate::popup::take_press_beyond_for_test();

        // SAFETY: sends activation messages directly to this test's own windows.
        unsafe {
            // Deactivating toward this window's own popup must NOT dismiss it.
            SendMessageW(
                app.hwnd(),
                WM_ACTIVATE,
                Some(WPARAM(WA_INACTIVE as usize)),
                Some(LPARAM(host_popup.0 as isize)),
            );
            assert!(crate::popup::take_press_beyond_for_test().is_empty());

            // Deactivating toward another window's popup MUST dismiss this window's popup.
            SendMessageW(
                app.hwnd(),
                WM_ACTIVATE,
                Some(WPARAM(WA_INACTIVE as usize)),
                Some(LPARAM(second_popup.0 as isize)),
            );
            assert_eq!(crate::popup::take_press_beyond_for_test(), vec![ROOT_ID]);

            // App switch sends both `WM_ACTIVATE(WA_INACTIVE, 0)` and `WM_ACTIVATEAPP(0)`:
            // top-level windows must fire `press_beyond` only once.
            SendMessageW(
                second_hwnd,
                WM_ACTIVATE,
                Some(WPARAM(WA_INACTIVE as usize)),
                Some(LPARAM(0)),
            );
            SendMessageW(
                second_hwnd,
                WM_ACTIVATEAPP,
                Some(WPARAM(0)),
                Some(LPARAM(0)),
            );
            assert_eq!(
                crate::popup::take_press_beyond_for_test(),
                vec![second_root.id()]
            );
        }

        crate::popup::clear(&surface, second_hwnd);
        crate::popup::clear(&surface, app.hwnd());
        app.stop();
        // SAFETY: destroys the test's own host window synchronously.
        unsafe { DestroyWindow(app.hwnd()).unwrap() };
    }

    #[test]
    fn should_reclaim_keyboard_covers_webview_child_and_background_guards() {
        // Out-of-process WebView2 child focused: GetFocus() returns NULL while our top-level root is foreground.
        assert!(should_reclaim_keyboard(
            true, false, true, false, true, true, false
        ));
        // In-process child HWND focused inside our window.
        assert!(should_reclaim_keyboard(
            true, false, true, false, false, true, true
        ));
        assert!(should_reclaim_keyboard(
            true, false, true, false, false, false, true
        ));
        // Same-thread sibling control focused in embedded mode: do NOT steal focus.
        assert!(!should_reclaim_keyboard(
            true, false, true, false, false, true, false
        ));
        // Another application is foreground (`GetFocus()` NULL, root not foreground): do NOT steal activation.
        assert!(!should_reclaim_keyboard(
            true, false, true, false, true, false, false
        ));
        // Background mode, non-focusable, invalid HWND, or already focused: never reclaim.
        assert!(!should_reclaim_keyboard(
            true, true, true, false, true, true, true
        ));
        assert!(!should_reclaim_keyboard(
            true, false, false, false, true, true, true
        ));
        assert!(!should_reclaim_keyboard(
            false, false, true, false, true, true, true
        ));
        assert!(!should_reclaim_keyboard(
            true, false, true, true, false, true, true
        ));
    }
    #[test]
    fn pointer_step_decodes_pen_hover_contact_barrel_and_cancel() {
        const PT_TOUCH: u32 = 2;
        const PT_PEN: u32 = 3;
        const PT_MOUSE: u32 = 4;
        const INRANGE: u32 = 0x0000_0002;
        const INCONTACT: u32 = 0x0000_0004;
        const FIRSTBUTTON: u32 = 0x0000_0010;
        const SECONDBUTTON: u32 = 0x0000_0020;
        const CANCELED: u32 = 0x0000_8000;
        const CHANGE_NONE: i32 = 0;
        const CHANGE_FIRST_DOWN: i32 = 1;
        const CHANGE_FIRST_UP: i32 = 2;
        const CHANGE_SECOND_DOWN: i32 = 3;
        const CHANGE_SECOND_UP: i32 = 4;

        // Pen hover enter, move and leave.
        assert_eq!(
            pointer_step(WM_POINTERENTER, PT_PEN, INRANGE, CHANGE_NONE, false),
            Some(PointerStep {
                kind: PointerKind::Move,
                button: 0,
                buttons: 0,
                touch: false,
                pen: true,
                clear_sample: false,
            })
        );
        // Holding barrel while hovering in the air must not press a button yet.
        assert_eq!(
            pointer_step(WM_POINTERUPDATE, PT_PEN, INRANGE, CHANGE_NONE, true),
            Some(PointerStep {
                kind: PointerKind::Move,
                button: 0,
                buttons: 0,
                touch: false,
                pen: true,
                clear_sample: false,
            })
        );
        assert_eq!(
            pointer_step(WM_POINTERLEAVE, PT_PEN, 0, CHANGE_NONE, false),
            Some(PointerStep {
                kind: PointerKind::Leave,
                button: 0,
                buttons: 0,
                touch: false,
                pen: true,
                clear_sample: true,
            })
        );

        // Pen tip down, drag, up (still in hover range), and up (out of range).
        assert_eq!(
            pointer_step(
                WM_POINTERDOWN,
                PT_PEN,
                INRANGE | INCONTACT | FIRSTBUTTON,
                CHANGE_FIRST_DOWN,
                false,
            ),
            Some(PointerStep {
                kind: PointerKind::Down,
                button: 0,
                buttons: 0b01,
                touch: false,
                pen: true,
                clear_sample: false,
            })
        );
        assert_eq!(
            pointer_step(
                WM_POINTERUPDATE,
                PT_PEN,
                INRANGE | INCONTACT | FIRSTBUTTON,
                CHANGE_NONE,
                false,
            ),
            Some(PointerStep {
                kind: PointerKind::Move,
                button: 0,
                buttons: 0b01,
                touch: false,
                pen: true,
                clear_sample: false,
            })
        );
        assert_eq!(
            pointer_step(WM_POINTERUP, PT_PEN, INRANGE, CHANGE_FIRST_UP, false),
            Some(PointerStep {
                kind: PointerKind::Up,
                button: 0,
                buttons: 0,
                touch: false,
                pen: true,
                clear_sample: false,
            })
        );
        assert_eq!(
            pointer_step(WM_POINTERUP, PT_PEN, 0, CHANGE_FIRST_UP, false),
            Some(PointerStep {
                kind: PointerKind::Up,
                button: 0,
                buttons: 0,
                touch: false,
                pen: true,
                clear_sample: true,
            })
        );

        // Barrel + tip secondary press / drag / release, plus hover barrel click.
        assert_eq!(
            pointer_step(
                WM_POINTERDOWN,
                PT_PEN,
                INRANGE | INCONTACT | SECONDBUTTON,
                CHANGE_SECOND_DOWN,
                true,
            ),
            Some(PointerStep {
                kind: PointerKind::Down,
                button: 1,
                buttons: 0b10,
                touch: false,
                pen: true,
                clear_sample: false,
            })
        );
        assert_eq!(
            pointer_step(
                WM_POINTERUPDATE,
                PT_PEN,
                INRANGE | INCONTACT | SECONDBUTTON,
                CHANGE_NONE,
                true,
            ),
            Some(PointerStep {
                kind: PointerKind::Move,
                button: 0,
                buttons: 0b10,
                touch: false,
                pen: true,
                clear_sample: false,
            })
        );
        assert_eq!(
            pointer_step(WM_POINTERUP, PT_PEN, INRANGE, CHANGE_SECOND_UP, true),
            Some(PointerStep {
                kind: PointerKind::Up,
                button: 1,
                buttons: 0,
                touch: false,
                pen: true,
                clear_sample: false,
            })
        );
        assert_eq!(
            pointer_step(
                WM_POINTERUPDATE,
                PT_PEN,
                INRANGE | SECONDBUTTON,
                CHANGE_SECOND_DOWN,
                true,
            ),
            Some(PointerStep {
                kind: PointerKind::Down,
                button: 1,
                buttons: 0b10,
                touch: false,
                pen: true,
                clear_sample: false,
            })
        );
        assert_eq!(
            pointer_step(WM_POINTERUPDATE, PT_PEN, INRANGE, CHANGE_SECOND_UP, false),
            Some(PointerStep {
                kind: PointerKind::Up,
                button: 1,
                buttons: 0,
                touch: false,
                pen: true,
                clear_sample: false,
            })
        );

        // Pen cancel via WM_POINTERCAPTURECHANGED or POINTER_FLAG_CANCELED.
        assert_eq!(
            pointer_step(
                WM_POINTERCAPTURECHANGED,
                PT_PEN,
                INRANGE,
                CHANGE_NONE,
                false
            ),
            Some(PointerStep {
                kind: PointerKind::Cancel,
                button: 0,
                buttons: 0,
                touch: false,
                pen: true,
                clear_sample: true,
            })
        );
        assert_eq!(
            pointer_step(
                WM_POINTERUP,
                PT_PEN,
                INRANGE | CANCELED,
                CHANGE_FIRST_UP,
                false,
            ),
            Some(PointerStep {
                kind: PointerKind::Cancel,
                button: 0,
                buttons: 0,
                touch: false,
                pen: true,
                clear_sample: true,
            })
        );

        // Touch ignores enter/leave and keeps contact reporting untouched.
        assert_eq!(
            pointer_step(WM_POINTERENTER, PT_TOUCH, INRANGE, CHANGE_NONE, false),
            None
        );
        assert_eq!(
            pointer_step(WM_POINTERLEAVE, PT_TOUCH, 0, CHANGE_NONE, false),
            None
        );
        assert_eq!(
            pointer_step(
                WM_POINTERDOWN,
                PT_TOUCH,
                INRANGE | INCONTACT | FIRSTBUTTON,
                CHANGE_FIRST_DOWN,
                false,
            ),
            Some(PointerStep {
                kind: PointerKind::Down,
                button: 0,
                buttons: 0,
                touch: true,
                pen: false,
                clear_sample: false,
            })
        );
        assert_eq!(
            pointer_step(WM_POINTERUP, PT_TOUCH, 0, CHANGE_FIRST_UP, false),
            Some(PointerStep {
                kind: PointerKind::Up,
                button: 0,
                buttons: 0,
                touch: true,
                pen: false,
                clear_sample: true,
            })
        );

        // Mouse is left to WM_MOUSE* messages.
        assert_eq!(
            pointer_step(WM_POINTERUPDATE, PT_MOUSE, INRANGE, CHANGE_NONE, false),
            None
        );
    }

    #[test]
    fn client_size_differs_tracks_real_client_resizes() {
        struct DestroyOnDrop(HWND);
        impl Drop for DestroyOnDrop {
            fn drop(&mut self) {
                // SAFETY: destroys the test's own window even on panic.
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }

        let surface = Surface::new(Default::default());
        let hwnd = create(
            &surface,
            "NSH WM_WINDOWPOSCHANGED client size check",
            (400, 300),
            None,
            false,
        )
        .unwrap();
        let _guard = DestroyOnDrop(hwnd);
        let expected_pixels = surface.pixel_size();
        let expected_scale = dpi(hwnd) as f32 / 96.0;
        assert!(expected_pixels.0 > 0 && expected_pixels.1 > 0);
        // Same client size: `WM_WINDOWPOSCHANGED` still reports `window_state`.
        assert!(!client_size_differs(&surface, hwnd));

        // Mismatched client size: `WM_WINDOWPOSCHANGED` defers to `WM_SIZE`.
        surface.resized((100, 80), 0.5);
        assert!(client_size_differs(&surface, hwnd));

        // After syncing, pixel size and scale match again.
        sync_size_now(&surface, hwnd);
        assert!(!client_size_differs(&surface, hwnd));
        assert_eq!(surface.pixel_size(), expected_pixels);
        assert!((surface.scale() - expected_scale).abs() <= f32::EPSILON);
    }

    struct ResetWheelSettings;

    impl Drop for ResetWheelSettings {
        fn drop(&mut self) {
            clear_wheel_settings();
        }
    }

    #[test]
    fn wheel_steps_clamps_raw_system_values() {
        assert_eq!(wheel_steps(0), 1.0);
        assert_eq!(wheel_steps(1), 1.0);
        assert_eq!(wheel_steps(3), 3.0);
        assert_eq!(wheel_steps(20), 20.0);
        assert_eq!(wheel_steps(50), 20.0);
        assert_eq!(wheel_steps(u32::MAX), 20.0);
    }

    #[test]
    fn wm_settingchange_clears_cached_wheel_settings() {
        struct DestroyOnDrop(HWND);
        impl Drop for DestroyOnDrop {
            fn drop(&mut self) {
                // SAFETY: destroys the test's own window even on panic.
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }

        let _reset = ResetWheelSettings;
        set_wheel_settings_for_test(Some(99.0), Some(77.0));
        assert_eq!(lines_per_notch(), 99.0);
        assert_eq!(chars_per_notch(), 77.0);
        clear_wheel_settings();
        assert_eq!(cached_wheel_settings_for_test(), (None, None));

        let surface = Surface::new(Default::default());
        let hwnd = create(
            &surface,
            "NSH WM_SETTINGCHANGE wheel cache",
            (200, 160),
            None,
            false,
        )
        .unwrap();
        let _guard = DestroyOnDrop(hwnd);

        for wparam in [
            WPARAM(SPI_SETWHEELSCROLLLINES.0 as usize),
            WPARAM(SPI_SETWHEELSCROLLCHARS.0 as usize),
            WPARAM(0),
        ] {
            set_wheel_settings_for_test(Some(99.0), Some(77.0));
            assert_eq!(lines_per_notch(), 99.0);
            assert_eq!(chars_per_notch(), 77.0);

            // SAFETY: sends `WM_SETTINGCHANGE` directly to this test's own hidden window.
            unsafe {
                SendMessageW(hwnd, WM_SETTINGCHANGE, Some(wparam), Some(LPARAM(0)));
            }
            assert_eq!(cached_wheel_settings_for_test(), (None, None));

            let lines = lines_per_notch();
            let chars = chars_per_notch();
            assert!((1.0..=20.0).contains(&lines));
            assert!((1.0..=20.0).contains(&chars));
            assert_eq!(lines, query_wheel_steps(SPI_GETWHEELSCROLLLINES));
            assert_eq!(chars, query_wheel_steps(SPI_GETWHEELSCROLLCHARS));
            assert_eq!(cached_wheel_settings_for_test(), (Some(lines), Some(chars)));
        }
    }

    #[test]
    fn wheel_messages_scale_vertical_by_lines_and_horizontal_by_chars() {
        use windows::Win32::Graphics::Gdi::ClientToScreen;

        struct DestroyOnDrop(HWND);
        impl Drop for DestroyOnDrop {
            fn drop(&mut self) {
                // SAFETY: destroys the test's own window even on panic.
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }

        struct WheelRecorder(Rc<RefCell<Vec<crate::input::WheelEvent>>>);

        impl crate::view::Hosted for WheelRecorder {
            fn draw(&self, _: &mut crate::render::DrawCx<'_>, _: (f32, f32)) {}

            fn raw(&self) -> bool {
                true
            }

            fn hit(&self, _: f32, _: f32, _: (f32, f32)) -> bool {
                true
            }

            fn wheel(&self, _: f32, _: f32, event: &crate::input::WheelEvent) -> bool {
                self.0.borrow_mut().push(*event);
                true
            }
        }

        let _reset = ResetWheelSettings;
        set_wheel_settings_for_test(Some(5.0), Some(2.0));

        let surface = Surface::new(Default::default());
        let hwnd = create(&surface, "NSH wheel scaling test", (200, 160), None, false).unwrap();
        let _guard = DestroyOnDrop(hwnd);

        let recorded = Rc::new(RefCell::new(Vec::new()));
        let frame = crate::geom::rect(0.0, 0.0, 200.0, 160.0);
        surface.root.state_mut().frame = frame;
        surface.root.state_mut().natives.push(crate::view::Native {
            rect: frame,
            item: Rc::new(WheelRecorder(recorded.clone())),
        });

        let wheel_wparam = |delta: i16| WPARAM(usize::from(delta as u16) << 16);
        let mut at = POINT { x: 10, y: 10 };
        // SAFETY: wheel messages addressed directly to this test's own hidden window.
        unsafe {
            assert!(ClientToScreen(hwnd, &mut at).as_bool());
            let lparam = LPARAM((u32::from(at.x as u16) | (u32::from(at.y as u16) << 16)) as isize);

            SendMessageW(hwnd, WM_MOUSEWHEEL, Some(wheel_wparam(120)), Some(lparam));
            SendMessageW(hwnd, WM_MOUSEWHEEL, Some(wheel_wparam(-60)), Some(lparam));
            SendMessageW(hwnd, WM_MOUSEHWHEEL, Some(wheel_wparam(120)), Some(lparam));
            SendMessageW(hwnd, WM_MOUSEHWHEEL, Some(wheel_wparam(-120)), Some(lparam));

            // Changing settings via `WM_SETTINGCHANGE` invalidates both caches.
            SendMessageW(
                hwnd,
                WM_SETTINGCHANGE,
                Some(WPARAM(SPI_SETWHEELSCROLLCHARS.0 as usize)),
                Some(LPARAM(0)),
            );
            assert_eq!(cached_wheel_settings_for_test(), (None, None));
            set_wheel_settings_for_test(Some(4.0), Some(7.0));
            SendMessageW(hwnd, WM_MOUSEWHEEL, Some(wheel_wparam(120)), Some(lparam));
            SendMessageW(hwnd, WM_MOUSEHWHEEL, Some(wheel_wparam(120)), Some(lparam));
        }

        let summary = |e: &crate::input::WheelEvent| (e.dx, e.dy, e.precise);
        let events = recorded.borrow();
        assert_eq!(events.len(), 6);
        assert_eq!(summary(&events[0]), (0.0, -80.0, false));
        assert_eq!(summary(&events[1]), (0.0, 40.0, true));
        assert_eq!(summary(&events[2]), (32.0, 0.0, false));
        assert_eq!(summary(&events[3]), (-32.0, 0.0, false));
        assert_eq!(summary(&events[4]), (0.0, -64.0, false));
        assert_eq!(summary(&events[5]), (112.0, 0.0, false));
    }
}
