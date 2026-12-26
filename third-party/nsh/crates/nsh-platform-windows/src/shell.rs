//! What a native window holds of `nsh/desktop`'s window API: one [`Shell`]
//! per window, the main one and every window of the app's own
//! ([`crate::app_window`]).
//!
//! - **Attributes** ([`Attrs`]): the window's kind's defaults with the
//!   app's over them, applied as the core sends what changed
//!   (`DesktopCommand::SetAttributes`, [`apply`]): window styles, the
//!   level, the taskbar, the system backdrop, capture protection, the
//!   taskbar button's progress, the title bar.
//! - **Policies** (`closeOnPress`, `closeOnEscape`, `closeOnBlur`) are
//!   read here when the user closes the window, presses Escape or the
//!   window loses the focus: answered on the spot, JS hears about it
//!   afterwards.
//! - **Limits** the window procedure enforces: the minimum and maximum
//!   size (`WM_GETMINMAXINFO`), what the
//!   user may do (`WM_SYSCOMMAND`).
//! - **Hit testing** ([`hit`]): the views marked `windowDrag`,
//!   `windowControl` and `windowResize` answer as the system's caption,
//!   buttons and borders, so the system moves, snaps and resizes the
//!   window (Windows 11 shows its snap layouts over a maximize control).

use std::cell::Cell;

use nsh_core::{
    desktop::{
        Backdrop, CloseReason, ProgressState, ResizeEdge, TitleBarControls, TitleBarOptions,
        TitleBarStyle, WindowAttributes, WindowControl, WindowFrameStyle, WindowKind, WindowLevel,
        WindowPointerEvents, WindowProgress, WindowRequest,
    },
    geometry::{Edges, Points, Size},
    platform::Appearance,
};
use windows::Win32::{
    Foundation::{COLORREF, HWND, POINT, RECT},
    Graphics::Dwm::{
        DWMWA_NCRENDERING_POLICY, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_WINDOW_CORNER_PREFERENCE,
        DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
    },
    UI::{Controls::MARGINS, WindowsAndMessaging::*},
};

use crate::surface::Surface;

/// What a window has now of the attributes: its kind's defaults with what
/// the app set over them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Attrs {
    pub(crate) title_bar: TitleBarOptions,
    pub(crate) frame: WindowFrameStyle,
    pub(crate) min_size: Option<Size<Points>>,
    pub(crate) max_size: Option<Size<Points>>,
    /// Content width / height the user's resizes keep (`aspectRatio`).
    pub(crate) aspect_ratio: Option<f32>,
    pub(crate) resizable: bool,
    pub(crate) movable: bool,
    pub(crate) minimizable: bool,
    pub(crate) maximizable: bool,
    pub(crate) closable: bool,
    pub(crate) focusable: bool,
    pub(crate) activate: bool,
    pub(crate) close_on_press: bool,
    pub(crate) close_on_escape: bool,
    pub(crate) close_on_blur: bool,
    pub(crate) level: WindowLevel,
    pub(crate) taskbar: bool,
    /// `pointerEvents: "none"`.
    pub(crate) click_through: bool,
    /// `pointerEvents: "box-none"` ([`crate::box_none`]).
    pub(crate) box_none: bool,
    pub(crate) transparent: bool,
    pub(crate) backdrop: Backdrop,
    pub(crate) shadow: bool,
    /// It shows in screen captures and recordings.
    pub(crate) capture: bool,
    pub(crate) progress: Option<WindowProgress>,
}

impl Default for Attrs {
    /// A normal window's.
    fn default() -> Attrs {
        let mut attrs = Attrs {
            title_bar: TitleBarOptions::default(),
            frame: WindowFrameStyle::Default,
            min_size: None,
            max_size: None,
            aspect_ratio: None,
            resizable: true,
            movable: true,
            minimizable: true,
            maximizable: true,
            closable: true,
            focusable: true,
            activate: true,
            close_on_press: true,
            close_on_escape: false,
            close_on_blur: false,
            level: WindowLevel::Normal,
            taskbar: true,
            click_through: false,
            box_none: false,
            transparent: false,
            backdrop: Backdrop::None,
            shadow: true,
            capture: true,
            progress: None,
        };
        attrs.merge(&WindowAttributes::for_kind(WindowKind::Normal));
        attrs
    }
}

impl Attrs {
    /// `kind`'s defaults.
    pub(crate) fn of_kind(kind: WindowKind) -> Attrs {
        let mut attrs = Attrs::default();
        attrs.merge(&WindowAttributes::for_kind(kind));
        attrs
    }

    /// The fields `diff` sets, over these.
    pub(crate) fn merge(&mut self, diff: &WindowAttributes) {
        macro_rules! take {
            ($($field:ident),*) => {$(
                if let Some(v) = diff.$field {
                    self.$field = v;
                }
            )*};
        }
        take!(
            title_bar,
            frame,
            min_size,
            max_size,
            aspect_ratio,
            resizable,
            movable,
            minimizable,
            maximizable,
            closable,
            focusable,
            activate,
            close_on_press,
            close_on_escape,
            close_on_blur,
            level,
            taskbar,
            transparent,
            backdrop,
            shadow,
            capture,
            progress
        );
        if let Some(pointer) = diff.pointer_events {
            self.click_through = pointer == WindowPointerEvents::None;
            self.box_none = pointer == WindowPointerEvents::BoxNone;
        }
    }

    /// The app draws the window's title bar: hidden, or no frame at all.
    pub(crate) fn custom_caption(&self) -> bool {
        self.frameless() || self.title_bar.style == TitleBarStyle::Hidden
    }

    /// No system frame: none asked for, or a see-through window (a frame
    /// around content the desktop shows through would draw a box nothing
    /// is in).
    pub(crate) fn frameless(&self) -> bool {
        self.frame == WindowFrameStyle::None || self.transparent
    }

    /// The system frame stays but its title bar is the app's: the caption
    /// buttons are drawn over the app ([`crate::chrome::draw`]).
    pub(crate) fn hidden_title_bar(&self) -> bool {
        !self.frameless() && self.title_bar.style == TitleBarStyle::Hidden
    }

    /// The window can be maximized by the user.
    pub(crate) fn can_maximize(&self) -> bool {
        self.maximizable && self.resizable
    }
}

/// The caption buttons a hidden title bar draws, from the right: close,
/// maximize (when it can), minimize (when it can); none when the app draws
/// its own (`controls: "app"`).
pub(crate) fn caption_buttons(attrs: &Attrs) -> Vec<u32> {
    if attrs.title_bar.controls == TitleBarControls::App {
        return Vec::new();
    }
    let mut buttons = vec![HTCLOSE];
    if attrs.can_maximize() {
        buttons.push(HTMAXBUTTON);
    }
    if attrs.minimizable {
        buttons.push(HTMINBUTTON);
    }
    buttons
}

/// The style bits [`styles`] decides; the others (visible, minimized,
/// maximized, disabled, child, clipping) are the window's own.
const STYLE_MASK: u32 = WS_POPUP.0
    | WS_CAPTION.0
    | WS_SYSMENU.0
    | WS_THICKFRAME.0
    | WS_MINIMIZEBOX.0
    | WS_MAXIMIZEBOX.0;

/// The extended style bits [`styles`] decides.
const EX_MASK: u32 = WS_EX_TOOLWINDOW.0
    | WS_EX_APPWINDOW.0
    | WS_EX_NOACTIVATE.0
    | WS_EX_LAYERED.0
    | WS_EX_TRANSPARENT.0
    | WS_EX_DLGMODALFRAME.0;

/// A window's styles for its kind and attributes (`owned`: it has an owner
/// window, so the taskbar leaves it out unless asked).
pub(crate) fn styles(kind: WindowKind, attrs: &Attrs, owned: bool) -> (u32, u32) {
    let mut style = if attrs.frameless() {
        // No frame: the system menu stays for the taskbar's menu, and
        // `WS_THICKFRAME` for the system's resizing and snapping (its
        // border is part of the client area: `WM_NCCALCSIZE`).
        WS_POPUP.0 | WS_SYSMENU.0
    } else {
        WS_CAPTION.0 | WS_SYSMENU.0
    };
    if attrs.resizable {
        style |= WS_THICKFRAME.0;
    }
    if attrs.frameless()
        && attrs.shadow
        && !attrs.transparent
        && matches!(
            kind,
            WindowKind::Normal | WindowKind::Dialog | WindowKind::Panel
        )
    {
        // DWM gives a window without a frame style no shadow, rounded
        // corners or border. `WS_CAPTION` (not `WS_THICKFRAME`, which
        // would let Snap resize it) keeps them; `WM_NCCALCSIZE` still
        // makes the whole window client area, and the hit test and
        // `SC_SIZE` keep it from being resized. Windows also animates
        // only a captioned window as it is maximized, restored and
        // minimized: a normal one is an overlapped window then, as one
        // with a hidden title bar.
        style |= WS_CAPTION.0;
        if kind == WindowKind::Normal {
            style &= !WS_POPUP.0;
        }
    }
    if attrs.minimizable {
        style |= WS_MINIMIZEBOX.0;
    }
    if attrs.can_maximize() {
        style |= WS_MAXIMIZEBOX.0;
    }
    let mut ex = 0;
    match kind {
        WindowKind::Normal => {}
        WindowKind::Dialog => {
            // The dialog frame, without the icon in its title bar.
            if attrs.frame == WindowFrameStyle::Default {
                ex |= WS_EX_DLGMODALFRAME.0;
            }
        }
        WindowKind::Panel | WindowKind::Popup | WindowKind::Overlay => ex |= WS_EX_TOOLWINDOW.0,
    }
    if !attrs.focusable {
        ex |= WS_EX_NOACTIVATE.0;
    }
    if attrs.click_through {
        // Clicks go to the windows below, of any process: only a layered
        // window's `WS_EX_TRANSPARENT` passes them on.
        ex |= WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
    } else if attrs.box_none {
        // Layered, so that `WS_EX_TRANSPARENT` passes presses on where it
        // has no views ([`crate::box_none`] sets it).
        ex |= WS_EX_LAYERED.0;
    }
    if attrs.taskbar && (owned || ex & WS_EX_TOOLWINDOW.0 != 0) {
        // In the taskbar although owned, or a tool window.
        ex &= !WS_EX_TOOLWINDOW.0;
        ex |= WS_EX_APPWINDOW.0;
    }
    (style, ex)
}

/// `current` with the bits [`styles`] decides replaced by `next`'s.
pub(crate) fn restyled(current: (u32, u32), next: (u32, u32)) -> (u32, u32) {
    (
        (current.0 & !STYLE_MASK) | (next.0 & STYLE_MASK),
        (current.1 & !EX_MASK) | (next.1 & EX_MASK),
    )
}

/// The first build of Windows 11 22H2, the first to draw a window's system
/// backdrop (`DWMWA_SYSTEMBACKDROP_TYPE`).
const SYSTEM_BACKDROP_BUILD: u32 = 22621;

/// The backdrop the system draws behind a window that asks for `backdrop`:
/// none before Windows 11 22H2, where the window keeps its own background.
pub(crate) fn system_backdrop(backdrop: Backdrop) -> Backdrop {
    system_backdrop_for(backdrop, crate::system::os_build())
}

fn system_backdrop_for(backdrop: Backdrop, build: u32) -> Backdrop {
    if build >= SYSTEM_BACKDROP_BUILD {
        backdrop
    } else {
        Backdrop::None
    }
}

/// The system backdrop for `backdrop` (`DWMWA_SYSTEMBACKDROP_TYPE`'s
/// values: none 1, Mica 2, Acrylic 3, Mica Alt 4).
pub(crate) fn backdrop_type(backdrop: Backdrop) -> i32 {
    match backdrop {
        Backdrop::None => 1,
        Backdrop::Window => 2,
        Backdrop::Sidebar => 4,
        Backdrop::Popover | Backdrop::Hud => 3,
    }
}

/// The taskbar button's progress (`ITaskbarList3`): its state flags
/// (`TBPF_*`) and the share done in ten thousandths, if it has one.
pub(crate) fn progress_flags(progress: Option<WindowProgress>) -> (i32, Option<u64>) {
    const NOPROGRESS: i32 = 0;
    const INDETERMINATE: i32 = 1;
    const NORMAL: i32 = 2;
    const ERROR: i32 = 4;
    const PAUSED: i32 = 8;
    let Some(progress) = progress else {
        return (NOPROGRESS, None);
    };
    let value = progress
        .value
        .filter(|v| v.0.is_finite())
        .map(|v| (v.0.clamp(0.0, 1.0) * 10_000.0).round() as u64);
    let flags = match (progress.state, value) {
        (ProgressState::Indeterminate, _) | (ProgressState::Normal, None) => INDETERMINATE,
        (ProgressState::Normal, Some(_)) => NORMAL,
        (ProgressState::Paused, _) => PAUSED,
        (ProgressState::Error, _) => ERROR,
    };
    // A paused or failed bar without a share shows full.
    let value = match flags {
        INDETERMINATE => None,
        _ => Some(value.unwrap_or(10_000)),
    };
    (flags, value)
}

/// The hit test code of a view of the app's title bar marked
/// `windowControl`, when the window lets the user do it (else the client
/// area's).
pub(crate) fn control_code(control: WindowControl, attrs: &Attrs) -> u32 {
    match control {
        WindowControl::Minimize if attrs.minimizable => HTMINBUTTON,
        WindowControl::Maximize if attrs.can_maximize() => HTMAXBUTTON,
        WindowControl::Close => HTCLOSE,
        _ => HTCLIENT,
    }
}

/// The hit test code of an edge or corner (`windowResize`).
pub(crate) fn edge_code(edge: ResizeEdge) -> u32 {
    match edge {
        ResizeEdge::Top => HTTOP,
        ResizeEdge::Bottom => HTBOTTOM,
        ResizeEdge::Left => HTLEFT,
        ResizeEdge::Right => HTRIGHT,
        ResizeEdge::TopLeft => HTTOPLEFT,
        ResizeEdge::TopRight => HTTOPRIGHT,
        ResizeEdge::BottomLeft => HTBOTTOMLEFT,
        ResizeEdge::BottomRight => HTBOTTOMRIGHT,
    }
}

/// What a frameless, resizable window's own border answers at `p` (client
/// pixels) in a client area of `size` pixels with a border `border`
/// pixels thick: an edge or a corner, `None` inside.
pub(crate) fn border_code(p: POINT, size: (i32, i32), border: i32) -> Option<u32> {
    let (w, h) = size;
    let corner = border * 2;
    let left = p.x < border;
    let right = p.x >= w - border;
    let top = p.y < border;
    let bottom = p.y >= h - border;
    let near_left = p.x < corner;
    let near_right = p.x >= w - corner;
    let near_top = p.y < corner;
    let near_bottom = p.y >= h - corner;
    Some(match () {
        _ if (top && near_left) || (left && near_top) => HTTOPLEFT,
        _ if (top && near_right) || (right && near_top) => HTTOPRIGHT,
        _ if (bottom && near_left) || (left && near_bottom) => HTBOTTOMLEFT,
        _ if (bottom && near_right) || (right && near_bottom) => HTBOTTOMRIGHT,
        _ if top => HTTOP,
        _ if bottom => HTBOTTOM,
        _ if left => HTLEFT,
        _ if right => HTRIGHT,
        _ => return None,
    })
}

/// Whether the window lets the user act on what hit test `code` names
/// (a border resizes only a resizable window, a caption moves only a
/// movable one); the client area's code otherwise.
pub(crate) fn allowed(code: u32, attrs: &Attrs, zoomed: bool) -> u32 {
    let resizes = matches!(
        code,
        HTLEFT | HTRIGHT | HTTOP | HTTOPLEFT | HTTOPRIGHT | HTBOTTOM | HTBOTTOMLEFT | HTBOTTOMRIGHT
    );
    if resizes && (!attrs.resizable || zoomed) {
        return HTCLIENT;
    }
    if code == HTCAPTION && !attrs.movable {
        return HTCLIENT;
    }
    code
}

/// Whether the window lets the user carry out system command `command`
/// (`WM_SYSCOMMAND`'s `wparam` with its low four bits cleared).
pub(crate) fn command_allowed(command: u32, attrs: &Attrs) -> bool {
    match command {
        SC_MOVE => attrs.movable,
        SC_SIZE => attrs.resizable,
        SC_MINIMIZE => attrs.minimizable,
        SC_MAXIMIZE => attrs.can_maximize(),
        SC_CLOSE => attrs.closable,
        _ => true,
    }
}

/// A window's minimum and maximum outer sizes in pixels (`None`: unset).
pub(crate) type TrackSizes = (Option<(i32, i32)>, Option<(i32, i32)>);

/// The minimum and maximum outer sizes (pixels) of a window whose frame
/// takes `extra` pixels, at `scale` pixels per point; `None` where the
/// app sets none.
pub(crate) fn track_sizes(attrs: &Attrs, scale: f32, extra: (i32, i32)) -> TrackSizes {
    let outer = |s: Size<Points>| {
        (
            (s.width.0 * scale).round() as i32 + extra.0,
            (s.height.0 * scale).round() as i32 + extra.1,
        )
    };
    (attrs.min_size.map(outer), attrs.max_size.map(outer))
}

/// The outer rect `(left, top, right, bottom)` a `WM_SIZING` drag by
/// `edge` (`WMSZ_*`) gets so the content (the rect less `extra` pixels of
/// frame) keeps `ratio` (width / height), within the track sizes
/// `(min, max)`: a side edge sets the height from the width, the top or
/// bottom edge the width from the height, a corner the height from the
/// width. The edge the user holds stays where they put it; the
/// opposite side gives.
pub(crate) fn aspect_sizing(
    rect: (i32, i32, i32, i32),
    edge: u32,
    ratio: f32,
    extra: (i32, i32),
    (min, max): TrackSizes,
) -> (i32, i32, i32, i32) {
    let (mut l, mut t, mut r, mut b) = rect;
    if !(ratio.is_finite() && ratio > 0.0) {
        return rect;
    }
    let ratio = f64::from(ratio);
    // The content's limits, in pixels, from the outer track sizes.
    let lo = min.map_or((1, 1), |(w, h)| {
        ((w - extra.0).max(1), (h - extra.1).max(1))
    });
    let hi = max.map_or((i32::MAX, i32::MAX), |(w, h)| {
        ((w - extra.0).max(1), (h - extra.1).max(1))
    });
    let by_height = matches!(edge, WMSZ_TOP | WMSZ_BOTTOM);
    if by_height {
        // The height the drag gives, within what both limits allow.
        let h_lo = f64::from(lo.1).max((f64::from(lo.0) / ratio).ceil());
        let h_hi = f64::from(hi.1).min((f64::from(hi.0) / ratio).floor());
        let mut h = f64::from((b - t - extra.1).max(1));
        if h_lo <= h_hi {
            h = h.clamp(h_lo, h_hi);
        }
        let h = h as i32;
        let w = (f64::from(h) * ratio).round() as i32;
        if edge == WMSZ_TOP {
            t = b - h - extra.1;
        } else {
            b = t + h + extra.1;
        }
        r = l + w + extra.0;
    } else {
        let w_lo = f64::from(lo.0).max((f64::from(lo.1) * ratio).ceil());
        let w_hi = f64::from(hi.0).min((f64::from(hi.1) * ratio).floor());
        let mut w = f64::from((r - l - extra.0).max(1));
        if w_lo <= w_hi {
            w = w.clamp(w_lo, w_hi);
        }
        let w = w as i32;
        let h = (f64::from(w) / ratio).round() as i32;
        if matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT) {
            l = r - w - extra.0;
        } else {
            r = l + w + extra.0;
        }
        if matches!(edge, WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
            t = b - h - extra.1;
        } else {
            b = t + h + extra.1;
        }
    }
    (l, t, r, b)
}

/// How the user asked to close a window, from what came before its
/// `WM_CLOSE`: `key` (Alt+F4 was pressed), `command` (a `SC_CLOSE` system
/// command: whether its point is on the window's close button, or none
/// for the keyboard), `caption` (the app's title bar's close button).
pub(crate) fn close_reason(key: bool, command: Option<SysClose>, caption: bool) -> CloseReason {
    if caption {
        return CloseReason::CloseButton;
    }
    if key {
        return CloseReason::Shortcut;
    }
    match command {
        Some(SysClose::Button) => CloseReason::CloseButton,
        Some(SysClose::Menu) => CloseReason::Menu,
        Some(SysClose::Elsewhere) => CloseReason::Taskbar,
        // A `WM_CLOSE` from outside the window: another program, the
        // system.
        None => CloseReason::System,
    }
}

/// Where a `SC_CLOSE` system command came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SysClose {
    /// The window's close button.
    Button,
    /// The window's system menu (with the mouse or the keyboard).
    Menu,
    /// Somewhere off the window: the taskbar's button, its thumbnail, the
    /// window switcher.
    Elsewhere,
}

/// What one native window holds of the app's window API.
pub(crate) struct Shell {
    /// Its kind (normal for the main window).
    pub(crate) kind: Cell<WindowKind>,
    /// Its attributes now.
    attrs: Cell<Attrs>,
    /// The window it is owned by and has disabled while it is modal.
    pub(crate) disabled_owner: Cell<Option<HWND>>,
    /// The hidden title bar's caption buttons: the one under the mouse
    /// (`HT*`, 0 for none), the one pressed.
    pub(crate) hover: Cell<u32>,
    pub(crate) pressed: Cell<u32>,
    /// The window is inactive (its caption buttons dim).
    pub(crate) inactive: Cell<bool>,
    /// Inside the system's move or resize loop.
    pub(crate) sizing: Cell<bool>,
    /// Alt+F4 was pressed, for the `WM_CLOSE` it makes.
    pub(crate) close_key: Cell<bool>,
    /// The `SC_CLOSE` the `WM_CLOSE` comes from.
    pub(crate) close_command: Cell<Option<SysClose>>,
    /// The app's caption close button was pressed.
    pub(crate) close_caption: Cell<bool>,
    /// The taskbar tab was deleted ([`Attrs::taskbar`] false on a window the
    /// taskbar would show): deleted again whenever the window is shown.
    pub(crate) tab_deleted: Cell<bool>,
    /// The main window's close was pressed and it closes once the app heard
    /// it ([`crate::window_close`]).
    pub(crate) closing: Cell<bool>,
    /// The title bar's area last reported (windows of the app's own).
    pub(crate) title_bar: Cell<Option<Edges<Points>>>,
    /// The material is the zoomed one's ([`set_material`]): square
    /// corners, no border over the screen's edges.
    pub(crate) zoomed_material: Cell<bool>,
    /// The system backdrop was set while the window was hidden: DWM keeps
    /// an opaque fallback for it until it is set again on the shown window
    /// ([`shown`]).
    pub(crate) backdrop_hidden: Cell<bool>,
}

impl Shell {
    /// A window of `kind` with its defaults.
    pub(crate) fn new(kind: WindowKind) -> Shell {
        Shell {
            kind: Cell::new(kind),
            attrs: Cell::new(Attrs::of_kind(kind)),
            disabled_owner: Cell::new(None),
            hover: Cell::new(0),
            pressed: Cell::new(0),
            inactive: Cell::new(false),
            sizing: Cell::new(false),
            close_key: Cell::new(false),
            close_command: Cell::new(None),
            close_caption: Cell::new(false),
            tab_deleted: Cell::new(false),
            closing: Cell::new(false),
            title_bar: Cell::new(None),
            zoomed_material: Cell::new(false),
            backdrop_hidden: Cell::new(false),
        }
    }

    /// Replaces its attributes.
    pub(crate) fn set(&self, attrs: Attrs) {
        self.attrs.set(attrs);
    }

    /// Its attributes now.
    pub(crate) fn attrs(&self) -> Attrs {
        self.attrs.get()
    }

    /// Takes `diff` over its attributes; the attributes before.
    pub(crate) fn merge(&self, diff: &WindowAttributes) -> Attrs {
        let before = self.attrs.get();
        let mut next = before;
        next.merge(diff);
        self.attrs.set(next);
        before
    }

    /// How the user asked to close it, read once for the `WM_CLOSE` they
    /// made.
    pub(crate) fn take_close_reason(&self) -> CloseReason {
        close_reason(
            self.close_key.take(),
            self.close_command.take(),
            self.close_caption.take(),
        )
    }
}

// --- On the native window ---------------------------------------------------------------

/// The level's place in the z-order. Floating, above-Dock and screen-saver
/// windows are all topmost on Win32. The desktop icon level is the bottom
/// of the normal windows.
fn level_order(level: WindowLevel) -> HWND {
    match level {
        WindowLevel::Floating | WindowLevel::AboveDock | WindowLevel::ScreenSaver => HWND_TOPMOST,
        WindowLevel::DesktopIcon => HWND_BOTTOM,
        _ => HWND_NOTOPMOST,
    }
}

/// Makes a layered window (click-through) show its content as it is: a
/// layered window draws nothing until it is given an opacity.
pub(crate) fn opaque_layer(hwnd: HWND) {
    // SAFETY: a plain call on a live window.
    let _ = unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA) };
}

/// `hwnd` was shown: the taskbar adds a tab for a window being shown, and
/// forgets the progress of a button it made again.
pub(crate) fn shown(hwnd: HWND) {
    let Some(shell) = crate::window::shell(hwnd) else {
        return;
    };
    if shell.tab_deleted.get() {
        set_tab(hwnd, false);
    }
    let attrs = shell.attrs();
    if attrs.progress.is_some() {
        set_progress(hwnd, attrs.progress);
    }
    if shell.backdrop_hidden.replace(false) && system_backdrop(attrs.backdrop) != Backdrop::None {
        // A backdrop set (or tinted dark) on the hidden window shows as
        // DWM's opaque gray fallback: the frame and backdrop set again on
        // the shown window bring the live material (#6706).
        crate::window::frame_changed(hwnd);
        refresh_backdrop(hwnd);
    }
}

/// Leaves `hwnd` out of screen captures and recordings (`capture: false`)
/// or puts it back: `WDA_EXCLUDEFROMCAPTURE`, which Windows 10 2004 and
/// later have; on earlier versions the call fails and the window still
/// shows in captures.
fn set_capture(hwnd: HWND, capture: bool) {
    let affinity = if capture {
        WDA_NONE
    } else {
        WDA_EXCLUDEFROMCAPTURE
    };
    // SAFETY: a plain call on a live top-level window of this process.
    if let Err(e) = unsafe { SetWindowDisplayAffinity(hwnd, affinity) } {
        log::debug!("window: `capture: {capture}` is not supported here: {e}");
    }
}

/// The taskbar made the window's button (again): its progress shows on it.
pub(crate) fn button_created(hwnd: HWND) {
    shown(hwnd);
}

/// Takes `diff`, the attributes the app changed, on top-level window
/// `hwnd`: the fields set are carried out.
pub(crate) fn apply(surface: &Surface, hwnd: HWND, diff: &WindowAttributes) {
    let Some(shell) = crate::window::shell(hwnd) else {
        return;
    };
    if !crate::window_state::top_level(hwnd) {
        return;
    }
    let before = shell.merge(diff);
    let mut after = shell.attrs();
    if after.transparent != before.transparent {
        // What shows the window is chosen when it is made.
        log::warn!("window: `transparent` is set when a window opens; the change is ignored");
        after.transparent = before.transparent;
        shell.set(after);
    }
    if let Some(title) = &diff.title {
        // SAFETY: a plain call with a NUL-terminated string.
        let _ = unsafe { SetWindowTextW(hwnd, &windows::core::HSTRING::from(title.as_str())) };
    }
    sync(surface, hwnd, Some(before), after);
}

/// Carries out on `hwnd` what differs between `before` and `after`
/// (everything without `before`: a window opening).
pub(crate) fn sync(surface: &Surface, hwnd: HWND, before: Option<Attrs>, after: Attrs) {
    let Some(shell) = crate::window::shell(hwnd) else {
        return;
    };
    let changed = |f: &dyn Fn(&Attrs) -> bool| before.as_ref().is_none_or(f);
    let frame = changed(&|b| {
        b.title_bar != after.title_bar
            || b.frame != after.frame
            || b.resizable != after.resizable
            || b.minimizable != after.minimizable
            || b.maximizable != after.maximizable
    });
    restyle(hwnd, &shell, &after);
    if changed(&|b| b.box_none != after.box_none)
        && let Some(id) = crate::window::root_id(hwnd)
        && let Some(surface) = crate::window::surface_of(hwnd)
    {
        crate::box_none::set(&surface, id, hwnd, after.box_none);
    }
    if frame {
        crate::chrome::frame_changed(surface, hwnd);
    }
    if changed(&|b| b.min_size != after.min_size || b.max_size != after.max_size)
        && (before.is_some() || after.min_size.is_some() || after.max_size.is_some())
    {
        clamp_size(hwnd, &after);
    }
    if changed(&|b| b.level != after.level)
        && (before.is_some() || after.level != WindowLevel::Normal)
    {
        set_level(hwnd, after.level);
    }
    if changed(&|b| b.taskbar != after.taskbar) {
        shell.tab_deleted.set(!after.taskbar);
        // SAFETY: a plain query.
        if unsafe { IsWindowVisible(hwnd) }.as_bool() {
            set_tab(hwnd, after.taskbar);
        }
    }
    let backdrop = system_backdrop(after.backdrop);
    if material_changed(before.as_ref(), &after) {
        set_material(hwnd, &after);
        // The background a composed window clears to follows its backdrop
        // ([`crate::surface::Surface::transparent`]).
        if before.is_some_and(|b| system_backdrop(b.backdrop) != backdrop) {
            surface.invalidate();
        }
    }
    if before.is_none() {
        set_color_scheme(surface, hwnd, Appearance::System);
    }
    if changed(&|b| b.progress != after.progress) && (before.is_some() || after.progress.is_some())
    {
        set_progress(hwnd, after.progress);
    }
    if changed(&|b| b.closable != after.closable) {
        set_closable(hwnd, after.closable);
    }
    if changed(&|b| b.capture != after.capture) && (before.is_some() || !after.capture) {
        set_capture(hwnd, after.capture);
        crate::popup::capture_changed(surface, hwnd);
    }
    if changed(&|b| b.closable != after.closable || b.minimizable != after.minimizable) {
        crate::window::invalidate(hwnd);
    }
}

/// Gives `hwnd` the styles of its kind and attributes; in full screen,
/// the frame it gets back.
fn restyle(hwnd: HWND, shell: &Shell, attrs: &Attrs) {
    // SAFETY: plain queries and calls on a live window of this thread.
    unsafe {
        let owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid());
        let mut next = styles(shell.kind.get(), attrs, owned);
        let current = (
            GetWindowLongPtrW(hwnd, GWL_STYLE) as u32,
            GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32,
        );
        if attrs.box_none {
            // Where the cursor is decides it ([`crate::box_none`]).
            next.1 |= current.1 & WS_EX_TRANSPARENT.0;
        }
        let (mut style, ex) = restyled(current, next);
        if crate::window::is_full_screen(hwnd) {
            crate::window::set_windowed_style(hwnd, (style & STYLE_MASK) as isize);
            style = current.0;
        }
        if (style, ex) == current {
            return;
        }
        // A window not shown yet keeps the content size it was made or
        // sized for: its frame grows or shrinks around it. One the user
        // sees keeps its frame where it is instead.
        let mut client = RECT::default();
        let keep = (!IsWindowVisible(hwnd).as_bool()
            && !IsZoomed(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
            && GetClientRect(hwnd, &mut client).is_ok())
        .then(|| (client.right - client.left, client.bottom - client.top))
        .filter(|&(w, h)| w > 0 && h > 0);
        SetWindowLongPtrW(hwnd, GWL_STYLE, style as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize);
        if ex & WS_EX_LAYERED.0 != 0 && current.1 & WS_EX_LAYERED.0 == 0 {
            opaque_layer(hwnd);
        }
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        if let Some(content) = keep {
            crate::window::fit_content(hwnd, content);
        }
    }
}

/// Keeps the window's content within its minimum and maximum sizes and its
/// aspect ratio, as resizing it would.
fn clamp_size(hwnd: HWND, attrs: &Attrs) {
    // SAFETY: plain queries.
    let free = unsafe { !IsZoomed(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
    if !free || crate::window::is_full_screen(hwnd) {
        return;
    }
    let mut client = RECT::default();
    // SAFETY: a query with a local out value.
    if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
        return;
    }
    let scale = crate::window::dpi(hwnd) as f32 / 96.0;
    let current = (client.right - client.left, client.bottom - client.top);
    let next = clamped(current, attrs, scale);
    if next != current {
        crate::window::fit_content(hwnd, next);
    }
}

/// A content size of `size` pixels within `attrs`' limits at `scale`.
pub(crate) fn clamped(size: (i32, i32), attrs: &Attrs, scale: f32) -> (i32, i32) {
    let px = |v: Points| (v.0 * scale).round() as i32;
    let (mut w, mut h) = size;
    if let Some(min) = attrs.min_size {
        w = w.max(px(min.width));
        h = h.max(px(min.height));
    }
    if let Some(max) = attrs.max_size {
        w = w.min(px(max.width).max(1));
        h = h.min(px(max.height).max(1));
    }
    (w.max(1), h.max(1))
}

fn set_level(hwnd: HWND, level: WindowLevel) {
    let order = level_order(level);
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    // SAFETY: plain calls and a query on a live window.
    let topmost = unsafe {
        if order == HWND_TOPMOST {
            // HWND_TOPMOST alone was seen to do nothing under the foreground window; cause unknown.
            let _ = SetWindowPos(hwnd, Some(HWND_TOP), 0, 0, 0, 0, flags);
        }
        let _ = SetWindowPos(hwnd, Some(order), 0, 0, 0, 0, flags);
        GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0
    };
    if topmost != (order == HWND_TOPMOST) {
        log::warn!("window: level {level:?} did not take (topmost: {topmost})");
    }
}

/// Shows the window's taskbar button, or takes it away. The taskbar
/// forgets a deleted tab when the window is shown again (or Explorer
/// restarts): [`shown`] deletes it again.
fn set_tab(hwnd: HWND, show: bool) {
    use windows::Win32::{
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
        UI::Shell::{ITaskbarList, TaskbarList},
    };
    // SAFETY: COM is initialized on the UI thread (`OleInitialize`); plain
    // calls on a live window.
    let result = unsafe {
        CoCreateInstance::<_, ITaskbarList>(&TaskbarList, None, CLSCTX_INPROC_SERVER).and_then(
            |taskbar| {
                taskbar.HrInit()?;
                if show {
                    taskbar.AddTab(hwnd)
                } else {
                    taskbar.DeleteTab(hwnd)
                }
            },
        )
    };
    if let Err(err) = result {
        log::warn!("window: taskbar: {err}");
    }
}

/// The window's material is the bare one's while it is zoomed
/// ([`set_material`]).
///
/// - A frameless window's client area is the monitor's then: the extended
///   frame's border would run along the screen's edges and the rounded
///   corners would cut them (a system-framed window hides both beyond the
///   monitor, which a frameless one has no room for).
/// - A window with its title bar hidden over a backdrop has its frame
///   extended into the whole client area, and zoomed, DWM draws its own
///   caption buttons there, laid out for a maximized caption: a couple of
///   pixels off the ones drawn over the app ([`crate::chrome::draw`]),
///   both showing wherever the app lets the backdrop through. Without the
///   non-client rendering DWM draws none; the backdrop stays.
///
/// A zoomed window has no use for its shadow or rounded corners either.
fn bare_when_zoomed(attrs: &Attrs) -> bool {
    attrs.frameless()
        || (attrs.hidden_title_bar() && system_backdrop(attrs.backdrop) != Backdrop::None)
}

/// Whether [`set_material`] runs: at open always, so a window with no
/// backdrop gets `DWMSBT_NONE` rather than the system's `AUTO`, which
/// tints a native title bar with the wallpaper (#7085); later only when
/// the backdrop, shadow or frame changed.
fn material_changed(before: Option<&Attrs>, after: &Attrs) -> bool {
    before.is_none_or(|b| {
        system_backdrop(b.backdrop) != system_backdrop(after.backdrop)
            || b.shadow != after.shadow
            || b.frameless() != after.frameless()
    })
}

/// The system backdrop (Windows 11 22H2's Mica and Acrylic; nothing
/// before), the shadow of a frameless window and its corners.
fn set_material(hwnd: HWND, attrs: &Attrs) {
    let frameless = attrs.frameless();
    // SAFETY: a plain query on a live window.
    let zoomed = bare_when_zoomed(attrs) && unsafe { IsZoomed(hwnd) }.as_bool();
    // A frameless window's shadow is the frame's, extended by a pixel;
    // a backdrop shows through the whole client area.
    let margin = if frameless && attrs.shadow && !attrs.transparent && !zoomed {
        1
    } else {
        0
    };
    let margins = MARGINS {
        cxLeftWidth: margin,
        cxRightWidth: margin,
        cyTopHeight: margin,
        cyBottomHeight: margin,
    };
    let kind = backdrop_type(system_backdrop(attrs.backdrop));
    // No shadow and square corners: a frameless window without a shadow
    // (or see-through) is only what the app draws.
    let bare = frameless && (!attrs.shadow || attrs.transparent);
    let policy: i32 = if bare || zoomed { 1 } else { 0 };
    let corners: i32 = if bare || zoomed { 1 } else { 0 };
    let set = |attribute, value: &i32| {
        // SAFETY: an i32-sized attribute value.
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                attribute,
                value as *const i32 as *const _,
                std::mem::size_of::<i32>() as u32,
            )
        }
    };
    // Each fails quietly where the system lacks it.
    let _ = set(DWMWA_SYSTEMBACKDROP_TYPE, &kind);
    let _ = set(DWMWA_NCRENDERING_POLICY, &policy);
    let _ = set(DWMWA_WINDOW_CORNER_PREFERENCE, &corners);
    // SAFETY: a plain call with a local structure.
    let _ = unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) };
    if let Some(shell) = crate::window::shell(hwnd) {
        shell.zoomed_material.set(zoomed);
        mark_hidden_backdrop(&shell, hwnd);
    }
}

/// A window was maximized or restored (`WM_SIZE`): its material follows
/// the zoom state, which [`set_material`] only saw when its attributes
/// changed.
pub(crate) fn zoom_changed(hwnd: HWND) {
    let Some(shell) = crate::window::shell(hwnd) else {
        return;
    };
    // SAFETY: a plain query on a live window.
    let zoomed = bare_when_zoomed(&shell.attrs()) && unsafe { IsZoomed(hwnd) }.as_bool();
    if shell.zoomed_material.get() != zoomed {
        set_material(hwnd, &shell.attrs());
    }
}

/// The window's frame dark or light: its own scheme, else the app's.
pub(crate) fn set_color_scheme(surface: &Surface, hwnd: HWND, scheme: Appearance) {
    let dark = match scheme {
        Appearance::Dark => true,
        Appearance::Light => false,
        _ => crate::system::dark(surface),
    };
    if crate::window::set_dark_title_bar(hwnd, dark) {
        refresh_backdrop(hwnd);
    }
    crate::window::invalidate(hwnd);
}

/// Sets the window's system backdrop again after its dark mode changed.
/// DWM tints Mica and Acrylic for the dark mode the window had when the
/// backdrop was set, and keeps that tint (until the material is set again,
/// as on a maximize) while the frame already follows. Setting the same
/// type again changes nothing, so the backdrop goes by way of none.
fn refresh_backdrop(hwnd: HWND) {
    let Some(shell) = crate::window::shell(hwnd) else {
        return;
    };
    mark_hidden_backdrop(&shell, hwnd);
    for kind in backdrop_refresh(system_backdrop(shell.attrs().backdrop)) {
        // SAFETY: an i32-sized attribute value; fails quietly where the
        // system lacks it.
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &kind as *const i32 as *const _,
                std::mem::size_of::<i32>() as u32,
            )
        };
    }
}

/// Notes a system backdrop set on hidden window `hwnd`, for [`shown`].
fn mark_hidden_backdrop(shell: &Shell, hwnd: HWND) {
    // SAFETY: a plain query on a live window.
    let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
    shell.backdrop_hidden.set(backdrop_needs_show(
        system_backdrop(shell.attrs().backdrop),
        visible,
    ));
}

/// Whether a system backdrop `backdrop` set while the window is (or is
/// not) `visible` has to be set again once it is shown.
fn backdrop_needs_show(backdrop: Backdrop, visible: bool) -> bool {
    !visible && backdrop != Backdrop::None
}

/// The `DWMWA_SYSTEMBACKDROP_TYPE` values that set system backdrop
/// `backdrop` again: none, then its own; nothing when there is none.
fn backdrop_refresh(backdrop: Backdrop) -> Vec<i32> {
    match backdrop {
        Backdrop::None => Vec::new(),
        backdrop => vec![backdrop_type(Backdrop::None), backdrop_type(backdrop)],
    }
}

/// Draws window `hwnd` (its caption buttons) dark: the app's scheme.
pub(crate) fn dark(surface: &Surface, _hwnd: HWND) -> bool {
    crate::system::dark(surface)
}

/// The progress on the window's taskbar button.
fn set_progress(hwnd: HWND, progress: Option<WindowProgress>) {
    use windows::Win32::{
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
        UI::Shell::{ITaskbarList3, TBPFLAG, TaskbarList},
    };
    let (flags, value) = progress_flags(progress);
    // SAFETY: COM is initialized on the UI thread; plain calls on a live
    // window (they fail before the taskbar made its button).
    let result = unsafe {
        CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER).and_then(
            |taskbar| {
                taskbar.HrInit()?;
                if let Some(value) = value {
                    taskbar.SetProgressValue(hwnd, value, 10_000)?;
                }
                taskbar.SetProgressState(hwnd, TBPFLAG(flags))
            },
        )
    };
    if let Err(err) = result {
        log::debug!("window: progress: {err}");
    }
}

/// The window menu's Close greyed, as the close button is with it.
fn set_closable(hwnd: HWND, closable: bool) {
    // SAFETY: plain calls on a live window's own menu.
    unsafe {
        let menu = GetSystemMenu(hwnd, false);
        if !menu.is_invalid() {
            let flags = if closable {
                MF_ENABLED
            } else {
                MF_GRAYED | MF_DISABLED
            };
            let _ = EnableMenuItem(menu, SC_CLOSE, MF_BYCOMMAND | flags);
        }
    }
}

/// Carries out `request` on top-level window `hwnd`; false for
/// [`WindowRequest::Close`], which the window's owner carries out.
pub(crate) fn request(hwnd: HWND, request: &WindowRequest) -> bool {
    use crate::window_state;
    if !window_state::top_level(hwnd) {
        return true;
    }
    // SAFETY: plain calls on a live window of this thread.
    unsafe {
        match request {
            WindowRequest::Show => {
                if !IsWindowVisible(hwnd).as_bool() {
                    crate::window::show(hwnd);
                }
            }
            WindowRequest::Hide => {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            WindowRequest::Focus => {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                } else if !IsWindowVisible(hwnd).as_bool() {
                    crate::window::show(hwnd);
                }
                if crate::window::shell(hwnd).is_none_or(|s| s.attrs().focusable) {
                    crate::window::set_foreground(hwnd);
                }
            }
            WindowRequest::Close => return false,
            WindowRequest::Minimize => {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            }
            WindowRequest::Restore => {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
            }
            WindowRequest::SetMode(mode) => window_state::set_mode(hwnd, *mode),
            WindowRequest::SetBounds(frame) => window_state::set_bounds(hwnd, frame),
            WindowRequest::SetContentSize { width, height } => {
                set_content_size(hwnd, *width, *height)
            }
            WindowRequest::SetPlacement(placement) => window_state::set_placement(hwnd, *placement),
            WindowRequest::Center { display } => window_state::center(hwnd, *display),
            WindowRequest::RequestAttention { critical } => request_attention(hwnd, *critical),
        }
    }
    true
}

/// Computes the resized outer rectangle (screen pixels) for
/// `WindowRequest::SetContentSize`.
///
/// Only axes explicitly requested (`Some`) are resized and clamped. When height
/// is requested, the height is clamped to `[min_h, max_h]` and to the monitor's
/// work area height (without violating `min_h` on very short screens). The top
/// edge stays anchored whenever the resized window's visible bottom fits above
/// `work_area.bottom`; otherwise `top` shifts upward smoothly into
/// `[work_area.top - hidden_top, max_top]` so the bottom of the window (such as
/// a footer bar) stays visible above the taskbar.
#[allow(clippy::too_many_arguments)]
fn clamp_content_resize_frame(
    current: RECT,
    frame_extra: (i32, i32),
    hidden_y: (i32, i32),
    requested_width: Option<Points>,
    requested_height: Option<Points>,
    scale: f32,
    min_size: Option<Size<Points>>,
    max_size: Option<Size<Points>>,
    work_area: Option<RECT>,
) -> RECT {
    let frame_extra = (frame_extra.0.max(0), frame_extra.1.max(0));
    let hidden_top = hidden_y.0.max(0).min(frame_extra.1);
    let hidden_bottom = hidden_y
        .1
        .max(0)
        .min(frame_extra.1.saturating_sub(hidden_top));
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let min_w = min_size
        .map(|s| s.width.0)
        .filter(|v| v.is_finite() && *v > 0.0)
        .map_or(1, |v| ((v * scale).round() as i32).max(1));
    let min_h = min_size
        .map(|s| s.height.0)
        .filter(|v| v.is_finite() && *v > 0.0)
        .map_or(1, |v| ((v * scale).round() as i32).max(1));
    let max_w = max_size
        .map(|s| s.width.0)
        .filter(|v| v.is_finite() && *v > 0.0)
        .map_or(i32::MAX, |v| ((v * scale).round() as i32).max(min_w));
    let max_h = max_size
        .map(|s| s.height.0)
        .filter(|v| v.is_finite() && *v > 0.0)
        .map_or(i32::MAX, |v| ((v * scale).round() as i32).max(min_h));

    let requested_width = requested_width.filter(|w| w.0.is_finite() && w.0 > 0.0);
    let requested_height = requested_height.filter(|h| h.0.is_finite() && h.0 > 0.0);

    let outer_w = match requested_width {
        Some(req_w) => ((req_w.0 * scale).ceil() as i32)
            .clamp(min_w, max_w)
            .saturating_add(frame_extra.0),
        None => current.right.saturating_sub(current.left).max(1),
    };

    let (outer_h, top) = match requested_height {
        Some(req_h) => {
            let mut outer_h = ((req_h.0 * scale).ceil() as i32)
                .clamp(min_h, max_h)
                .saturating_add(frame_extra.1);
            let min_outer_h = min_h.saturating_add(frame_extra.1);
            let top = if let Some(work) = work_area
                && work.bottom > work.top
            {
                let work_h = work.bottom.saturating_sub(work.top);
                let hidden_sum = hidden_top.saturating_add(hidden_bottom);
                let min_vis_h = min_outer_h.saturating_sub(hidden_sum).max(1);
                if work_h >= min_vis_h {
                    outer_h = outer_h.min(work_h.saturating_add(hidden_sum));
                } else {
                    outer_h = min_outer_h;
                }
                let prev_vis_bottom = current.bottom.saturating_sub(hidden_bottom);
                let next_vis_bottom = current
                    .top
                    .saturating_add(outer_h)
                    .saturating_sub(hidden_bottom);
                if prev_vis_bottom <= work.bottom && next_vis_bottom > work.bottom {
                    let min_top = work.top.saturating_sub(hidden_top);
                    work.bottom
                        .saturating_sub(outer_h)
                        .saturating_add(hidden_bottom)
                        .max(min_top)
                } else {
                    current.top
                }
            } else {
                current.top
            };
            (outer_h, top)
        }
        None => (
            current.bottom.saturating_sub(current.top).max(1),
            current.top,
        ),
    };

    RECT {
        left: current.left,
        top,
        right: current.left.saturating_add(outer_w.max(1)),
        bottom: top.saturating_add(outer_h.max(1)),
    }
}

/// Sizes the window's content area: what `sizeToContent` asks for. A maximized
/// window or one in full screen keeps the size its mode gives it.
pub(crate) fn set_content_size(hwnd: HWND, width: Option<Points>, height: Option<Points>) {
    // SAFETY: plain queries.
    let (free, visible) = unsafe {
        (
            !IsZoomed(hwnd).as_bool() && !IsIconic(hwnd).as_bool(),
            IsWindowVisible(hwnd).as_bool(),
        )
    };
    let mode_locked = !visible
        && crate::window::held_placement(hwnd)
            .is_some_and(|p| p.mode != nsh_core::desktop::WindowMode::Normal);
    if !free || crate::window::is_full_screen(hwnd) || mode_locked {
        return;
    }
    let req_w = width.filter(|w| w.0.is_finite() && w.0 > 0.0);
    let req_h = height.filter(|h| h.0.is_finite() && h.0 > 0.0);
    if req_w.is_none() && req_h.is_none() {
        return;
    }
    let mut rect = RECT::default();
    // SAFETY: query with a local out value.
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return;
    }
    let scale = crate::window::dpi(hwnd) as f32 / 96.0;
    let (l, t, r, b) = crate::window::frame_extents(hwnd);
    let top_extra = t.max(0);
    let bottom_extra = b.max(0);
    let (_, mt, _, mb) = crate::window_state::margins(hwnd, rect);
    let attrs = crate::window::shell(hwnd).map(|s| s.attrs());
    let work = crate::window_state::resize_area_of(hwnd);
    let next = clamp_content_resize_frame(
        rect,
        (
            l.max(0).saturating_add(r.max(0)),
            top_extra.saturating_add(bottom_extra),
        ),
        (mt.clamp(0, top_extra), mb.clamp(0, bottom_extra)),
        req_w,
        req_h,
        scale,
        attrs.and_then(|a| a.min_size),
        attrs.and_then(|a| a.max_size),
        work,
    );
    if next == rect {
        if !visible {
            crate::window::hold_content_size(hwnd, req_w, req_h);
        }
        return;
    }
    let moved = (next.left != rect.left, next.top != rect.top);
    let flags = if !moved.0 && !moved.1 {
        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE
    } else {
        SWP_NOZORDER | SWP_NOACTIVATE
    };
    // SAFETY: a plain call on a live window.
    let resized = unsafe {
        SetWindowPos(
            hwnd,
            None,
            next.left,
            next.top,
            next.right.saturating_sub(next.left).max(1),
            next.bottom.saturating_sub(next.top).max(1),
            flags,
        )
    };
    if resized.is_ok() && !visible {
        crate::window::hold_content_size(hwnd, req_w, req_h);
    }
}

/// Flashes the window's taskbar button: until the user comes to it when
/// `critical`, else a few times.
fn request_attention(hwnd: HWND, critical: bool) {
    let info = FLASHWINFO {
        cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
        hwnd,
        dwFlags: if critical {
            FLASHW_ALL | FLASHW_TIMERNOFG
        } else {
            FLASHW_TRAY
        },
        uCount: if critical { 0 } else { 3 },
        dwTimeout: 0,
    };
    // A headless app has no taskbar button to flash.
    if crate::headless::is_enabled() {
        return;
    }
    // SAFETY: a valid structure for a live window.
    let _ = unsafe { FlashWindowEx(&info) };
}

#[cfg(test)]
mod tests {
    use nsh_core::{
        desktop::WindowAttributes,
        geometry::{Percentage, px, size},
    };

    use super::*;

    /// `capture: false` leaves the window out of screen captures
    /// (`WDA_EXCLUDEFROMCAPTURE`) and `true` puts it back (#7141).
    #[test]
    fn capture_sets_the_display_affinity() {
        let surface = Surface::new(Default::default());
        let hwnd = crate::window::create(&surface, "NSH #7141", (240, 160), None, false).unwrap();
        let affinity = || {
            let mut value = 0u32;
            // SAFETY: a plain query on the test's own window.
            unsafe { GetWindowDisplayAffinity(hwnd, &mut value) }.unwrap();
            value
        };
        let mut diff = WindowAttributes::default();
        diff.capture = Some(false);
        apply(&surface, hwnd, &diff);
        assert!(!crate::window::shell(hwnd).unwrap().attrs().capture);
        assert_eq!(affinity(), WDA_EXCLUDEFROMCAPTURE.0);
        diff.capture = Some(true);
        apply(&surface, hwnd, &diff);
        assert_eq!(affinity(), WDA_NONE.0);
        // SAFETY: the test's own window.
        let _ = unsafe { DestroyWindow(hwnd) };
    }

    /// A frameless window that cannot be resized keeps DWM's shadow,
    /// corners and border (#6329): a frame style, yet all client area and
    /// no resize border.
    #[test]
    fn a_frameless_fixed_window_keeps_its_shadow_and_stays_fixed() {
        use windows::Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::WindowsAndMessaging::{
                GetClientRect, GetWindowRect, HTCLIENT, SW_SHOWNOACTIVATE, SendMessageW,
                ShowWindow, WM_NCHITTEST,
            },
        };
        let surface = Surface::new(Default::default());
        let hwnd = crate::window::create(&surface, "NSH #6329", (360, 240), None, false).unwrap();
        let mut diff = WindowAttributes::default();
        diff.frame = Some(WindowFrameStyle::None);
        diff.resizable = Some(false);
        diff.shadow = Some(true);
        apply(&surface, hwnd, &diff);
        // SAFETY: plain calls and queries on the test's own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            // Kept open a while to look at (`NSH_TEST_HOLD_MS`).
            if let Ok(ms) = std::env::var("NSH_TEST_HOLD_MS") {
                use windows::Win32::UI::WindowsAndMessaging::{
                    DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
                };
                let end = std::time::Instant::now()
                    + std::time::Duration::from_millis(ms.parse().unwrap());
                while std::time::Instant::now() < end {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&msg);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            assert_ne!(style & WS_CAPTION.0, 0, "a frame style for the shadow");
            assert_eq!(style & WS_THICKFRAME.0, 0, "no resize border");
            let (mut outer, mut inner) = (RECT::default(), RECT::default());
            let _ = GetWindowRect(hwnd, &mut outer);
            let _ = GetClientRect(hwnd, &mut inner);
            assert_eq!(outer.right - outer.left, inner.right, "no frame width");
            assert_eq!(outer.bottom - outer.top, inner.bottom, "no caption");
            // The edges and corners answer the client area: nothing resizes.
            for (x, y) in [
                (outer.left, outer.top),
                (outer.right - 1, outer.bottom - 1),
                (outer.left, (outer.top + outer.bottom) / 2),
                ((outer.left + outer.right) / 2, outer.bottom - 1),
            ] {
                let at = LPARAM(((y as u16 as isize) << 16) | x as u16 as isize);
                let code = SendMessageW(hwnd, WM_NCHITTEST, Some(WPARAM(0)), Some(at)).0 as u32;
                assert_eq!(code, HTCLIENT, "({x}, {y})");
            }
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn a_hidden_window_takes_and_leaves_the_topmost_levels() {
        let surface = Surface::new(Default::default());
        let hwnd = crate::window::create(&surface, "NSH level", (320, 240), None, false).unwrap();
        // SAFETY: a plain query on the test's own window.
        let topmost =
            || unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST.0 != 0;
        for level in [
            WindowLevel::Floating,
            WindowLevel::AboveDock,
            WindowLevel::ScreenSaver,
        ] {
            set_level(hwnd, level);
            assert!(topmost(), "{level:?} makes the window topmost");
            set_level(hwnd, WindowLevel::Normal);
            assert!(!topmost(), "normal after {level:?} takes topmost away");
        }
        // SAFETY: the test's own window, destroyed once.
        let _ = unsafe { DestroyWindow(hwnd) };
    }

    #[test]
    fn kinds_have_their_styles() {
        let normal = styles(
            WindowKind::Normal,
            &Attrs::of_kind(WindowKind::Normal),
            false,
        );
        assert_eq!(
            normal.0 & STYLE_MASK,
            WS_OVERLAPPEDWINDOW.0 & STYLE_MASK,
            "a normal window has the whole frame"
        );
        assert_eq!(normal.1, 0);

        let dialog = styles(
            WindowKind::Dialog,
            &Attrs::of_kind(WindowKind::Dialog),
            true,
        );
        assert_eq!(dialog.0 & (WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0), 0);
        assert_ne!(dialog.0 & WS_CAPTION.0, 0);
        assert_ne!(dialog.1 & WS_EX_DLGMODALFRAME.0, 0);
        assert_eq!(dialog.1 & WS_EX_APPWINDOW.0, 0, "not in the taskbar");

        let panel = styles(WindowKind::Panel, &Attrs::of_kind(WindowKind::Panel), true);
        assert_ne!(panel.1 & WS_EX_TOOLWINDOW.0, 0, "a small caption");

        let popup = styles(WindowKind::Popup, &Attrs::of_kind(WindowKind::Popup), true);
        assert_ne!(popup.0 & WS_POPUP.0, 0);
        assert_eq!(popup.0 & (WS_CAPTION.0 | WS_THICKFRAME.0), 0);

        let overlay = styles(
            WindowKind::Overlay,
            &Attrs::of_kind(WindowKind::Overlay),
            true,
        );
        let wanted =
            WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
        assert_eq!(overlay.1 & wanted, wanted);
        assert_ne!(overlay.0 & WS_POPUP.0, 0);
    }

    #[test]
    fn a_frameless_normal_window_keeps_its_caption_for_the_animations() {
        let mut attrs = Attrs::of_kind(WindowKind::Normal);
        attrs.frame = WindowFrameStyle::None;
        let (style, _) = styles(WindowKind::Normal, &attrs, false);
        assert_eq!(style & WS_CAPTION.0, WS_CAPTION.0);
        assert_eq!(style & WS_POPUP.0, 0);

        attrs.transparent = true;
        let (style, _) = styles(WindowKind::Normal, &attrs, false);
        assert_ne!(style & WS_POPUP.0, 0, "see-through: no caption");
        assert_eq!(style & WS_CAPTION.0, 0);
    }

    #[test]
    fn attributes_change_the_styles() {
        let mut attrs = Attrs::of_kind(WindowKind::Normal);
        let mut diff = WindowAttributes::default();
        diff.resizable = Some(false);
        attrs.merge(&diff);
        let (style, _) = styles(WindowKind::Normal, &attrs, false);
        assert_eq!(style & (WS_THICKFRAME.0 | WS_MAXIMIZEBOX.0), 0);
        assert_ne!(style & WS_MINIMIZEBOX.0, 0);

        // Frameless and not resizable, with a shadow: a frame style for
        // DWM's shadow, corners and border, but no resize border.
        let mut diff = WindowAttributes::default();
        diff.frame = Some(WindowFrameStyle::None);
        attrs.merge(&diff);
        let (style, _) = styles(WindowKind::Normal, &attrs, false);
        assert_ne!(style & WS_CAPTION.0, 0, "keeps the shadow");
        assert_eq!(style & WS_THICKFRAME.0, 0, "not resizable");
        let mut diff = WindowAttributes::default();
        diff.shadow = Some(false);
        attrs.merge(&diff);
        let (style, _) = styles(WindowKind::Normal, &attrs, false);
        assert_eq!(style & (WS_CAPTION.0 | WS_THICKFRAME.0), 0, "bare");

        // An owned window asked into the taskbar.
        let mut dialog = Attrs::of_kind(WindowKind::Dialog);
        let mut diff = WindowAttributes::default();
        diff.taskbar = Some(true);
        dialog.merge(&diff);
        assert_ne!(
            styles(WindowKind::Dialog, &dialog, true).1 & WS_EX_APPWINDOW.0,
            0
        );

        // A panel asked into the taskbar loses its tool window style.
        let mut panel = Attrs::of_kind(WindowKind::Panel);
        panel.merge(&diff);
        let (_, ex) = styles(WindowKind::Panel, &panel, true);
        assert_eq!(ex & WS_EX_TOOLWINDOW.0, 0);
        assert_ne!(ex & WS_EX_APPWINDOW.0, 0);
    }

    #[test]
    fn a_box_none_window_is_layered_and_passes_where_the_cursor_says() {
        let mut attrs = Attrs::of_kind(WindowKind::Popup);
        let mut diff = WindowAttributes::default();
        diff.pointer_events = Some(WindowPointerEvents::BoxNone);
        attrs.merge(&diff);
        assert!(attrs.box_none && !attrs.click_through);
        let (_, ex) = styles(WindowKind::Popup, &attrs, false);
        // Layered, and passing presses on only when the cursor is over no
        // view of its (`box_none`), not by its styles.
        assert_ne!(ex & WS_EX_LAYERED.0, 0);
        assert_eq!(ex & WS_EX_TRANSPARENT.0, 0);
        // `auto` again: neither.
        diff.pointer_events = Some(WindowPointerEvents::Auto);
        attrs.merge(&diff);
        assert!(!attrs.box_none);
        let (_, ex) = styles(WindowKind::Popup, &attrs, false);
        assert_eq!(ex & (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0), 0);
    }

    #[test]
    fn restyling_keeps_the_windows_own_bits() {
        let current = (
            WS_OVERLAPPEDWINDOW.0 | WS_VISIBLE.0 | WS_MAXIMIZE.0 | WS_DISABLED.0,
            WS_EX_NOREDIRECTIONBITMAP.0,
        );
        let next = (WS_POPUP.0 | WS_SYSMENU.0, WS_EX_TOOLWINDOW.0);
        let (style, ex) = restyled(current, next);
        assert_eq!(
            style,
            WS_POPUP.0 | WS_SYSMENU.0 | WS_VISIBLE.0 | WS_MAXIMIZE.0 | WS_DISABLED.0
        );
        assert_eq!(ex, WS_EX_TOOLWINDOW.0 | WS_EX_NOREDIRECTIONBITMAP.0);
    }

    #[test]
    fn the_material_is_applied_at_open_even_with_no_backdrop() {
        let attrs = Attrs::of_kind(WindowKind::Normal);
        assert_eq!(attrs.backdrop, Backdrop::None);
        assert!(material_changed(None, &attrs), "#7085: DWMSBT_NONE at open");
        assert!(!material_changed(Some(&attrs), &attrs));
        let mut mica = attrs;
        mica.backdrop = Backdrop::Window;
        assert_eq!(
            material_changed(Some(&attrs), &mica),
            system_backdrop(Backdrop::Window) != Backdrop::None
        );
    }

    #[test]
    fn a_hidden_title_bar_over_a_backdrop_goes_bare_when_zoomed() {
        let mut attrs = Attrs::of_kind(WindowKind::Normal);
        assert!(!bare_when_zoomed(&attrs), "the system's title bar");
        attrs.title_bar.style = TitleBarStyle::Hidden;
        assert!(!bare_when_zoomed(&attrs), "hidden, over no backdrop");
        attrs.backdrop = Backdrop::Window;
        assert_eq!(
            bare_when_zoomed(&attrs),
            system_backdrop(Backdrop::Window) != Backdrop::None,
            "hidden, with a system backdrop requested"
        );
        attrs.title_bar.style = TitleBarStyle::Default;
        assert!(!bare_when_zoomed(&attrs), "the system's, over a backdrop");
        attrs.frame = WindowFrameStyle::None;
        assert!(bare_when_zoomed(&attrs), "frameless");
    }

    #[test]
    fn a_backdrop_is_set_again_by_way_of_none() {
        assert!(backdrop_refresh(Backdrop::None).is_empty());
        for backdrop in [Backdrop::Window, Backdrop::Sidebar, Backdrop::Popover] {
            assert_eq!(
                backdrop_refresh(backdrop),
                [backdrop_type(Backdrop::None), backdrop_type(backdrop)]
            );
        }
    }

    #[test]
    fn a_backdrop_set_while_hidden_is_set_again_when_shown() {
        // #6706: a dark popover opened hidden showed DWM's opaque fallback.
        for backdrop in [Backdrop::Window, Backdrop::Sidebar, Backdrop::Popover] {
            assert!(backdrop_needs_show(backdrop, false));
            assert!(!backdrop_needs_show(backdrop, true));
        }
        assert!(!backdrop_needs_show(Backdrop::None, false));
    }

    #[test]
    fn system_backdrops_require_windows_11_22h2() {
        for backdrop in [
            Backdrop::None,
            Backdrop::Window,
            Backdrop::Sidebar,
            Backdrop::Popover,
            Backdrop::Hud,
        ] {
            assert_eq!(system_backdrop_for(backdrop, 22620), Backdrop::None);
            assert_eq!(system_backdrop_for(backdrop, 22621), backdrop);
        }
    }

    #[test]
    fn backdrops_map_to_the_system_materials() {
        assert_eq!(backdrop_type(Backdrop::None), 1);
        assert_eq!(backdrop_type(Backdrop::Window), 2);
        assert_eq!(backdrop_type(Backdrop::Sidebar), 4);
        assert_eq!(backdrop_type(Backdrop::Popover), 3);
        assert_eq!(backdrop_type(Backdrop::Hud), 3);
    }

    #[test]
    fn progress_maps_to_the_taskbar_states() {
        let progress = |value: Option<f32>, state| {
            let mut p = WindowProgress::default();
            p.value = value.map(Percentage);
            p.state = state;
            Some(p)
        };
        assert_eq!(progress_flags(None), (0, None));
        assert_eq!(
            progress_flags(progress(Some(0.25), ProgressState::Normal)),
            (2, Some(2500))
        );
        assert_eq!(
            progress_flags(progress(None, ProgressState::Normal)),
            (1, None)
        );
        assert_eq!(
            progress_flags(progress(Some(0.5), ProgressState::Indeterminate)),
            (1, None)
        );
        assert_eq!(
            progress_flags(progress(Some(2.0), ProgressState::Paused)),
            (8, Some(10_000))
        );
        assert_eq!(
            progress_flags(progress(None, ProgressState::Error)),
            (4, Some(10_000))
        );
    }

    #[test]
    fn controls_and_edges_hit_test_as_the_systems() {
        let normal = Attrs::of_kind(WindowKind::Normal);
        assert_eq!(control_code(WindowControl::Maximize, &normal), HTMAXBUTTON);
        assert_eq!(control_code(WindowControl::Minimize, &normal), HTMINBUTTON);
        assert_eq!(control_code(WindowControl::Close, &normal), HTCLOSE);
        let dialog = Attrs::of_kind(WindowKind::Dialog);
        assert_eq!(control_code(WindowControl::Maximize, &dialog), HTCLIENT);
        assert_eq!(edge_code(ResizeEdge::BottomRight), HTBOTTOMRIGHT);
        assert_eq!(allowed(HTBOTTOMRIGHT, &normal, false), HTBOTTOMRIGHT);
        assert_eq!(allowed(HTBOTTOMRIGHT, &normal, true), HTCLIENT, "maximized");
        let popup = Attrs::of_kind(WindowKind::Popup);
        assert_eq!(allowed(HTLEFT, &popup, false), HTCLIENT, "not resizable");
        assert_eq!(allowed(HTCAPTION, &popup, false), HTCAPTION);
        let overlay = Attrs::of_kind(WindowKind::Overlay);
        assert_eq!(allowed(HTCAPTION, &overlay, false), HTCLIENT, "not movable");
    }

    #[test]
    fn a_frameless_border_has_edges_and_corners() {
        let at = |x, y| border_code(POINT { x, y }, (400, 300), 8);
        assert_eq!(at(200, 150), None);
        assert_eq!(at(2, 150), Some(HTLEFT));
        assert_eq!(at(398, 150), Some(HTRIGHT));
        assert_eq!(at(200, 1), Some(HTTOP));
        assert_eq!(at(200, 299), Some(HTBOTTOM));
        assert_eq!(at(3, 3), Some(HTTOPLEFT));
        assert_eq!(
            at(12, 2),
            Some(HTTOPLEFT),
            "the corner reaches along the edge"
        );
        assert_eq!(at(397, 290), Some(HTBOTTOMRIGHT));
    }

    #[test]
    fn system_commands_follow_the_attributes() {
        let overlay = Attrs::of_kind(WindowKind::Overlay);
        for command in [SC_MOVE, SC_SIZE, SC_MINIMIZE, SC_MAXIMIZE, SC_CLOSE] {
            assert!(!command_allowed(command, &overlay), "{command:x}");
            assert!(command_allowed(command, &Attrs::default()), "{command:x}");
        }
        assert!(command_allowed(SC_RESTORE, &overlay));
    }

    #[test]
    fn size_limits_are_outer_pixels() {
        let attrs = Attrs {
            min_size: Some(size(px(300.0), px(200.0))),
            ..Default::default()
        };
        let (min, max) = track_sizes(&attrs, 1.5, (16, 39));
        assert_eq!(min, Some((466, 339)));
        assert_eq!(max, None);
    }

    #[test]
    fn aspect_ratio_drags_keep_the_content_at_the_ratio() {
        let extra = (16, 39);
        let none = (None, None);
        let content = |(l, t, r, b): (i32, i32, i32, i32)| (r - l - extra.0, b - t - extra.1);
        // The right edge: the width stays, the bottom follows.
        let rect = aspect_sizing((100, 100, 916, 500), WMSZ_RIGHT, 2.0, extra, none);
        assert_eq!(content(rect), (800, 400));
        assert_eq!((rect.0, rect.1, rect.2), (100, 100, 916));
        // The bottom edge: the height stays, the right side follows.
        let rect = aspect_sizing((100, 100, 300, 539), WMSZ_BOTTOM, 2.0, extra, none);
        assert_eq!(content(rect), (800, 400));
        assert_eq!((rect.0, rect.1, rect.3), (100, 100, 539));
        // The top edge: the bottom stays put.
        let rect = aspect_sizing((100, 100, 300, 539), WMSZ_TOP, 2.0, extra, none);
        assert_eq!((rect.3, content(rect)), (539, (800, 400)));
        // The top left corner: the bottom right corner stays put.
        let rect = aspect_sizing((100, 100, 916, 900), WMSZ_TOPLEFT, 2.0, extra, none);
        assert_eq!((rect.2, rect.3, content(rect)), (916, 900, (800, 400)));
        // The limits hold with the ratio: a height of at least 300 needs a
        // width of 600.
        let min = Some((300 + extra.0, 300 + extra.1));
        let rect = aspect_sizing((0, 0, 216, 239), WMSZ_RIGHT, 2.0, extra, (min, None));
        assert_eq!(content(rect), (600, 300));
        // A ratio out of range leaves the drag alone.
        let rect = (0, 0, 216, 239);
        assert_eq!(aspect_sizing(rect, WMSZ_RIGHT, f32::NAN, extra, none), rect);
    }

    #[test]
    fn close_reasons_follow_what_came_first() {
        assert_eq!(close_reason(false, None, true), CloseReason::CloseButton);
        assert_eq!(
            close_reason(true, Some(SysClose::Menu), false),
            CloseReason::Shortcut
        );
        assert_eq!(
            close_reason(false, Some(SysClose::Button), false),
            CloseReason::CloseButton
        );
        assert_eq!(
            close_reason(false, Some(SysClose::Menu), false),
            CloseReason::Menu
        );
        assert_eq!(
            close_reason(false, Some(SysClose::Elsewhere), false),
            CloseReason::Taskbar
        );
        assert_eq!(close_reason(false, None, false), CloseReason::System);
    }

    #[test]
    fn shells_merge_diffs() {
        let shell = Shell::new(WindowKind::Popup);
        assert!(shell.attrs().close_on_blur);
        let mut diff = WindowAttributes::default();
        diff.close_on_blur = Some(false);
        diff.pointer_events = Some(WindowPointerEvents::None);
        let before = shell.merge(&diff);
        assert!(before.close_on_blur);
        assert!(!shell.attrs().close_on_blur);
        assert!(shell.attrs().click_through);
        assert!(!shell.attrs().box_none);
        assert!(shell.attrs().custom_caption(), "a popup has no frame");
        assert_eq!(caption_buttons(&shell.attrs()), vec![HTCLOSE]);
        assert_eq!(
            caption_buttons(&Attrs::default()),
            vec![HTCLOSE, HTMAXBUTTON, HTMINBUTTON]
        );
    }

    #[test]
    fn app_drawn_controls_draw_no_caption_buttons() {
        let shell = Shell::new(WindowKind::Normal);
        let mut bar = TitleBarOptions::default();
        bar.style = TitleBarStyle::Hidden;
        bar.controls = TitleBarControls::App;
        let mut diff = WindowAttributes::default();
        diff.title_bar = Some(bar);
        shell.merge(&diff);
        let attrs = shell.attrs();
        assert!(attrs.hidden_title_bar());
        assert!(caption_buttons(&attrs).is_empty());
        // The buttons' meaning stays: the app's own close still asks.
        assert!(attrs.closable && attrs.minimizable && attrs.can_maximize());
    }

    #[test]
    fn clamp_content_resize_frame_only_resizes_requested_axes() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let current = RECT {
            left: 300,
            top: 200,
            right: 1020,
            bottom: 500,
        };
        let height_only = clamp_content_resize_frame(
            current,
            (0, 0),
            (0, 0),
            None,
            Some(px(420.0)),
            1.0,
            Some(size(px(200.0), px(100.0))),
            Some(size(px(680.0), px(560.0))),
            Some(work),
        );
        // Width was not requested, so the existing 720px width is left untouched.
        assert_eq!(height_only.right - height_only.left, 720);
        assert_eq!(height_only.bottom - height_only.top, 420);
        assert_eq!(height_only.top, 200);

        // Width-only resize leaves height and top untouched even if current height exceeds max.
        let tall = RECT {
            left: 300,
            top: 200,
            right: 980,
            bottom: 900,
        };
        let width_only = clamp_content_resize_frame(
            tall,
            (0, 0),
            (0, 0),
            Some(px(500.0)),
            None,
            1.0,
            Some(size(px(200.0), px(100.0))),
            Some(size(px(680.0), px(560.0))),
            Some(work),
        );
        assert_eq!(width_only.right - width_only.left, 500);
        assert_eq!(width_only.bottom - width_only.top, 700);
        assert_eq!(width_only.top, 200);
    }

    #[test]
    fn clamp_content_resize_frame_keeps_top_anchored_when_space_is_ample() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let current = RECT {
            left: 380,
            top: 160,
            right: 1060,
            bottom: 460,
        };
        let result = clamp_content_resize_frame(
            current,
            (0, 0),
            (0, 0),
            Some(px(680.0)),
            Some(px(480.0)),
            1.0,
            Some(size(px(200.0), px(100.0))),
            Some(size(px(680.0), px(560.0))),
            Some(work),
        );
        assert_eq!(result.left, 380);
        assert_eq!(result.top, 160);
        assert_eq!(result.right - result.left, 680);
        assert_eq!(result.bottom - result.top, 480);
    }

    #[test]
    fn clamp_content_resize_frame_shifts_up_smoothly_above_taskbar_and_clamps_to_work_area() {
        // 1920x1080 @ 150% DPI: work area height 1020px (~680pt), popup opened centered at top=240.
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1020,
        };
        let current = RECT {
            left: 450,
            top: 240,
            right: 1470,
            bottom: 840,
        };
        // Growing to 560pt (840px) would reach y=1080 (> 1020). Shifts top up to 180 so the full
        // 840px height is preserved flush above the taskbar.
        let shifted = clamp_content_resize_frame(
            current,
            (0, 0),
            (0, 0),
            None,
            Some(px(560.0)),
            1.5,
            Some(size(px(200.0), px(100.0))),
            Some(size(px(680.0), px(560.0))),
            Some(work),
        );
        assert_eq!(shifted.bottom - shifted.top, 840);
        assert_eq!(shifted.top, 180);
        assert_eq!(shifted.bottom, 1020);

        // 1920x1080 @ 200% DPI: work area height 1000px (500pt) < 560pt (1120px) max height.
        let hidpi_work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1000,
        };
        let capped = clamp_content_resize_frame(
            RECT {
                left: 280,
                top: 100,
                right: 1640,
                bottom: 900,
            },
            (0, 0),
            (0, 0),
            None,
            Some(px(560.0)),
            2.0,
            Some(size(px(200.0), px(100.0))),
            Some(size(px(680.0), px(560.0))),
            Some(hidpi_work),
        );
        assert_eq!(capped.top, 0);
        assert_eq!(capped.bottom, 1000);
        assert_eq!(capped.bottom - capped.top, 1000);
    }

    #[test]
    fn clamp_content_resize_frame_preserves_min_height_and_handles_invalid_inputs() {
        let short_work = RECT {
            left: 0,
            top: 40,
            right: 1280,
            bottom: 190,
        };
        let current = RECT {
            left: 300,
            top: 50,
            right: 980,
            bottom: 190,
        };
        let result = clamp_content_resize_frame(
            current,
            (0, 0),
            (0, 0),
            Some(px(680.0)),
            Some(px(400.0)),
            1.0,
            Some(size(px(200.0), px(220.0))),
            Some(size(px(680.0), px(560.0))),
            Some(short_work),
        );
        assert_eq!(result.bottom - result.top, 220);
        assert_eq!(result.top, 40);

        // Zero, negative, and NaN requests leave an existing frameless window's size and position untouched.
        let normal = RECT {
            left: 300,
            top: 200,
            right: 980,
            bottom: 520,
        };
        for (w, h) in [
            (Some(px(0.0)), Some(px(0.0))),
            (Some(px(0.0)), None),
            (None, Some(px(0.0))),
            (Some(px(f32::NAN)), Some(px(-50.0))),
        ] {
            let unchanged = clamp_content_resize_frame(
                normal,
                (0, 0),
                (0, 0),
                w,
                h,
                1.0,
                None,
                None,
                Some(short_work),
            );
            assert_eq!(unchanged, normal);
        }

        // Invalid scale falls back to 1.0, max < min honors min, and None work_area keeps top.
        let clamped = clamp_content_resize_frame(
            current,
            (0, 0),
            (0, 0),
            Some(px(10.0)),
            Some(px(10.0)),
            f32::NAN,
            Some(size(px(200.0), px(220.0))),
            Some(size(px(150.0), px(180.0))),
            None,
        );
        assert_eq!(clamped.right - clamped.left, 200);
        assert_eq!(clamped.bottom - clamped.top, 220);
        assert_eq!(clamped.top, 50);
    }

    #[test]
    fn clamp_content_resize_frame_accounts_for_dwm_margins_and_negative_secondary_display() {
        // Framed window with 39px non-client height (32px title bar + 7px invisible bottom border).
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let framed = clamp_content_resize_frame(
            RECT {
                left: 100,
                top: 500,
                right: 916,
                bottom: 839,
            },
            (16, 39),
            (0, 7),
            None,
            Some(px(560.0)),
            1.0,
            Some(size(px(200.0), px(100.0))),
            Some(size(px(1200.0), px(800.0))),
            Some(work),
        );
        // outer_h = 560 + 39 = 599, visible bottom = top + 599 - 7 = 1040 -> top = 448.
        assert_eq!(framed.bottom - framed.top, 599);
        assert_eq!(framed.top, 448);
        assert_eq!(framed.bottom - 7, 1040);

        // Stale DWM margins larger than frame_extra are clamped so client area is never treated as
        // invisible border (e.g. frameless popup during rapid consecutive SetContentSize calls).
        let frameless_stale = clamp_content_resize_frame(
            RECT {
                left: 100,
                top: 600,
                right: 780,
                bottom: 900,
            },
            (0, 0),
            (0, 12),
            None,
            Some(px(560.0)),
            1.0,
            Some(size(px(200.0), px(100.0))),
            Some(size(px(680.0), px(560.0))),
            Some(work),
        );
        assert_eq!(frameless_stale.bottom - frameless_stale.top, 560);
        assert_eq!(frameless_stale.top, 480);
        assert_eq!(frameless_stale.bottom, 1040);

        // Framed window capped to work_h: outer_h = work_h + hidden_bottom, visible bottom == work.bottom.
        let framed_capped = clamp_content_resize_frame(
            RECT {
                left: 100,
                top: 200,
                right: 916,
                bottom: 539,
            },
            (16, 39),
            (0, 7),
            None,
            Some(px(1400.0)),
            1.0,
            Some(size(px(200.0), px(100.0))),
            None,
            Some(work),
        );
        assert_eq!(framed_capped.bottom - framed_capped.top, 1040 + 7);
        assert_eq!(framed_capped.top, 0);
        assert_eq!(framed_capped.bottom - 7, 1040);

        // Secondary display positioned above and left of primary display (negative coordinates).
        let secondary = RECT {
            left: -1920,
            top: -1080,
            right: 0,
            bottom: -40,
        };
        let shifted = clamp_content_resize_frame(
            RECT {
                left: -1300,
                top: -400,
                right: -620,
                bottom: -150,
            },
            (0, 0),
            (0, 0),
            Some(px(680.0)),
            Some(px(560.0)),
            1.0,
            Some(size(px(200.0), px(100.0))),
            Some(size(px(680.0), px(560.0))),
            Some(secondary),
        );
        assert_eq!(shifted.left, -1300);
        assert_eq!(shifted.bottom - shifted.top, 560);
        assert_eq!(shifted.top, -600);
        assert_eq!(shifted.bottom, -40);
    }
    #[test]
    fn clamp_content_resize_frame_allows_overlay_levels_to_span_full_display_over_taskbar() {
        // Full display is 1080px tall while the work area stops at 1040px above a 40px taskbar.
        let full_display = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let work_area = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let current = RECT {
            left: 100,
            top: 0,
            right: 500,
            bottom: 900,
        };

        // Normal window clamps to the 1040px work area.
        let normal = clamp_content_resize_frame(
            current,
            (0, 0),
            (0, 0),
            None,
            Some(Points(1080.0)),
            1.0,
            None,
            None,
            Some(work_area),
        );
        assert_eq!(
            normal,
            RECT {
                left: 100,
                top: 0,
                right: 500,
                bottom: 1040
            }
        );

        // AboveDock / ScreenSaver window passes the 1080px full display and reaches over the taskbar.
        let overlay = clamp_content_resize_frame(
            current,
            (0, 0),
            (0, 0),
            None,
            Some(Points(1080.0)),
            1.0,
            None,
            None,
            Some(full_display),
        );
        assert_eq!(
            overlay,
            RECT {
                left: 100,
                top: 0,
                right: 500,
                bottom: 1080
            }
        );
    }

    #[test]
    fn clamp_content_resize_frame_keeps_top_when_already_outside_area() {
        // Windows 11 800px display, work area 0..740px, scale 125%.
        let work = RECT {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 740,
        };
        let full = RECT {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 800,
        };

        // Dragged half below the screen (top=625, bottom=925), shrinks by 4pt or grows by 1pt.
        let half_below = RECT {
            left: 100,
            top: 625,
            right: 500,
            bottom: 925,
        };
        let shrunk = clamp_content_resize_frame(
            half_below,
            (0, 0),
            (0, 0),
            None,
            Some(Points(236.0)),
            1.25,
            None,
            None,
            Some(work),
        );
        assert_eq!(shrunk.top, 625);
        assert_eq!(shrunk.bottom - shrunk.top, 295);

        let grown = clamp_content_resize_frame(
            half_below,
            (0, 0),
            (0, 0),
            None,
            Some(Points(241.0)),
            1.25,
            None,
            None,
            Some(work),
        );
        assert_eq!(grown.top, 625);
        assert_eq!(grown.bottom - grown.top, 302);

        // AboveDock placed below the screen (top=1000, bottom=1200) growing by 4pt stays at top=1000.
        let below_full = RECT {
            left: 100,
            top: 1000,
            right: 500,
            bottom: 1200,
        };
        let next = clamp_content_resize_frame(
            below_full,
            (0, 0),
            (0, 0),
            None,
            Some(Points(164.0)),
            1.25,
            None,
            None,
            Some(full),
        );
        assert_eq!(next.top, 1000);
        assert_eq!(next.bottom - next.top, 205);

        // Placed above the screen (top=-2000, bottom=-1700) shrinking by 4pt stays at top=-2000.
        let above_screen = RECT {
            left: 100,
            top: -2000,
            right: 500,
            bottom: -1700,
        };
        let next = clamp_content_resize_frame(
            above_screen,
            (0, 0),
            (0, 0),
            None,
            Some(Points(236.0)),
            1.25,
            None,
            None,
            Some(work),
        );
        assert_eq!(next.top, -2000);
        assert_eq!(next.bottom - next.top, 295);
    }
}
