//! What the app reads of its windows and the displays (`WindowRef.state()`,
//! `windowState()`, `displays()`) and the requests that move them
//! (`setMode`, `setBounds`, `setPlacement`, `center`), for any top-level
//! window: the main one, whose state goes into the environment (the
//! engine settles its moves), and the app's own ([`crate::app_window`]),
//! which report theirs as events.
//!
//! Screen points are laid out per monitor ([`screens`]): a window's
//! rectangle converts on the monitor it is on, at that monitor's scale.

mod screens;

use std::cell::{Cell, RefCell};

use nsh_core::{
    desktop::{
        Display, DisplayId, WindowFrame, WindowLevel, WindowMode, WindowPlacement, WindowState,
    },
    geometry::{Bounds, Points, point},
};
pub(crate) use screens::{Screen, Screens};
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{ClientToScreen, MONITOR_DEFAULTTONEAREST, MonitorFromWindow},
    UI::WindowsAndMessaging::*,
};

use crate::{surface::Surface, window};

thread_local! {
    /// The monitors, read once and again when they change ([`refresh`]).
    static SCREENS: RefCell<Option<Screens>> = const { RefCell::new(None) };
    /// The window being placed. Its `WM_DPICHANGED` keeps the
    /// size it was given instead of taking the suggested one.
    static PLACING: Cell<isize> = const { Cell::new(0) };
}

/// The app is placing `hwnd`. Moved onto a monitor of another scale,
/// the window gets `WM_DPICHANGED` during the move, with a rectangle that is
/// the size it was just given scaled once more by the change of scale: that
/// size is already in the new monitor's pixels, so it is kept.
pub(crate) fn placing(hwnd: HWND) -> bool {
    hwnd.0 as isize != 0 && PLACING.with(Cell::get) == hwnd.0 as isize
}

/// Runs `f` with the monitors.
fn with_screens<R>(f: impl FnOnce(&Screens) -> R) -> R {
    SCREENS.with(|s| {
        let mut s = s.borrow_mut();
        f(s.get_or_insert_with(Screens::read))
    })
}

/// Reads the monitors again (`WM_DISPLAYCHANGE`, `WM_DPICHANGED`,
/// `WM_SETTINGCHANGE`): whether the displays changed.
pub(crate) fn refresh() -> bool {
    let next = Screens::read();
    SCREENS.with(|s| {
        let mut s = s.borrow_mut();
        let changed = s
            .as_ref()
            .is_none_or(|old| old.displays() != next.displays());
        *s = Some(next);
        changed
    })
}

/// The displays.
pub(crate) fn displays() -> Vec<Display> {
    with_screens(Screens::displays)
}

/// A top-level window, not a child of the embedding app's.
pub(crate) fn top_level(hwnd: HWND) -> bool {
    // SAFETY: a plain query of a window of this thread.
    !hwnd.is_invalid() && unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32 & WS_CHILD.0 == 0
}

fn placement_of(hwnd: HWND) -> Option<WINDOWPLACEMENT> {
    let mut placement = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: a query with a local out value.
    unsafe { GetWindowPlacement(hwnd, &mut placement) }
        .is_ok()
        .then_some(placement)
}

fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: a query with a local out value.
    unsafe { GetWindowRect(hwnd, &mut rect) }
        .is_ok()
        .then_some(rect)
}

/// What a window's rectangle takes beyond what shows of it, in pixels:
/// left, top, right, bottom.
pub(crate) type Margins = (i32, i32, i32, i32);

/// What shows of `hwnd`: its window rectangle without the part of its
/// frame that does not show. Windows 10 and 11 keep a window's resize
/// borders outside its visible edge (left, right and bottom; a few pixels
/// that take the pointer but draw nothing), and a maximized window's frame
/// hangs over its monitor's edges. A window's bounds are what the user
/// sees of it, as on the other platforms.
fn visible_rect(hwnd: HWND) -> Option<RECT> {
    let rect = window_rect(hwnd)?;
    Some(inset(rect, margins(hwnd, rect)))
}

/// What `hwnd`'s rectangle `rect` takes beyond its visible edge now.
pub(crate) fn margins(hwnd: HWND, rect: RECT) -> Margins {
    if window::is_full_screen(hwnd) {
        return (0, 0, 0, 0);
    }
    if zoomed(hwnd) {
        // What hangs over the work area. The compositor's frame bounds
        // follow the window's a moment later: as the window maximizes,
        // when its state is read, they are still its normal frame's.
        return work_area_of(hwnd).map_or((0, 0, 0, 0), |work| {
            (
                (work.left - rect.left).max(0),
                (work.top - rect.top).max(0),
                (rect.right - work.right).max(0),
                (rect.bottom - work.bottom).max(0),
            )
        });
    }
    frame_margins(hwnd, rect)
        .or_else(|| window::normal_margins(hwnd, window::dpi(hwnd)))
        .unwrap_or_else(|| crate::chrome::invisible_frame(hwnd))
}

/// The work area of the monitor `hwnd` is on, in pixels.
fn work_area_of(hwnd: HWND) -> Option<RECT> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain calls with a local out value.
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info).as_bool()
    }
    .then_some(info.rcWork)
}

/// What `rect` takes beyond the frame the desktop compositor shows of
/// `hwnd`: `None` without its answer, with one that is not of this
/// rectangle (a frame not inside it, or past a frame's width from it), or
/// before the window shows (the compositor's frame is its whole rectangle
/// then, which would read as no invisible border).
fn frame_margins(hwnd: HWND, rect: RECT) -> Option<Margins> {
    use windows::Win32::{
        Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
        UI::WindowsAndMessaging::IsWindowVisible,
    };
    // DWM reports the minimized icon's frame, not the margins of rcNormalPosition.
    // SAFETY: both queries take a live window handle.
    if unsafe { !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() } {
        return None;
    }
    let mut frame = RECT::default();
    // SAFETY: a RECT out value, as the attribute is.
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut frame as *mut RECT as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
    }
    .is_ok();
    let m = (
        frame.left - rect.left,
        frame.top - rect.top,
        rect.right - frame.right,
        rect.bottom - frame.bottom,
    );
    // A frame's resize border is a few pixels at most (8 at 100%), the
    // same on the left and the right: anything else is a frame the
    // compositor has not caught up with yet (one that just moved).
    let limit = 8 * window::dpi(hwnd) as i32 / 96 + 1;
    let fits = |v: i32| (0..=limit).contains(&v);
    (ok && m.0 == m.2 && fits(m.0) && fits(m.1) && fits(m.3)).then_some(m)
}

/// What `hwnd`'s rectangle takes beyond its visible edge in the normal
/// mode: what its normal rectangle (`rcNormalPosition`, a whole window
/// rectangle) gives and takes. A maximized or full screen window's frame
/// is not its normal one; what it was the last time the window was in
/// the normal mode is ([`crate::window::normal_margins`]), else what the
/// system's frame leaves invisible. A window not shown yet has no frame
/// in the compositor (its extended frame bounds are its whole rectangle),
/// so its answer is not asked for; nor is a minimized window's, whose
/// frame is its icon's (no bottom border), not its normal one.
fn normal_margins(hwnd: HWND) -> Margins {
    let dpi = window::dpi(hwnd);
    // SAFETY: a plain query.
    let minimized = unsafe { IsIconic(hwnd) }.as_bool();
    if !zoomed(hwnd)
        && !minimized
        && !window::is_full_screen(hwnd)
        && let Some(m) = window_rect(hwnd).and_then(|rect| frame_margins(hwnd, rect))
    {
        window::set_normal_margins(hwnd, m, dpi);
        return m;
    }
    window::normal_margins(hwnd, dpi).unwrap_or_else(|| crate::chrome::invisible_frame(hwnd))
}

fn inset(rect: RECT, (l, t, r, b): Margins) -> RECT {
    RECT {
        left: rect.left + l,
        top: rect.top + t,
        right: rect.right - r,
        bottom: rect.bottom - b,
    }
}

fn outset(rect: RECT, (l, t, r, b): Margins) -> RECT {
    inset(rect, (-l, -t, -r, -b))
}

/// `WINDOWPLACEMENT`'s rectangles are in workspace coordinates (from the
/// work area's corner) for windows that are not tool windows: the offset
/// to screen pixels on `screen`.
fn workspace_offset(hwnd: HWND, screen: &Screen) -> (i32, i32) {
    // SAFETY: a plain query.
    let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    if ex & WS_EX_TOOLWINDOW.0 != 0 {
        (0, 0)
    } else {
        (
            screen.work.left - screen.native.left,
            screen.work.top - screen.native.top,
        )
    }
}

fn offset(rect: RECT, (dx, dy): (i32, i32)) -> RECT {
    RECT {
        left: rect.left + dx,
        top: rect.top + dy,
        right: rect.right + dx,
        bottom: rect.bottom + dy,
    }
}

/// The monitor `hwnd` is on.
fn screen_of(screens: &Screens, hwnd: HWND, rect: RECT) -> Option<Screen> {
    // SAFETY: a plain query.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    screens
        .of(monitor)
        .or_else(|| screens.native_screen(rect))
        .cloned()
}

/// What `hwnd` is now: its mode, bounds, normal bounds and display.
pub(crate) fn state(hwnd: HWND) -> Option<WindowState> {
    if !top_level(hwnd) {
        return None;
    }
    let rect = visible_rect(hwnd)?;
    let placement = placement_of(hwnd)?;
    let normal_margins = normal_margins(hwnd);
    with_screens(|screens| {
        let screen = screen_of(screens, hwnd, rect)?;
        // SAFETY: plain queries on a live window.
        let (minimized, shown) =
            unsafe { (IsIconic(hwnd).as_bool(), IsWindowVisible(hwnd).as_bool()) };
        // In a background app: the window that would have the keyboard.
        let foreground = window::foreground() == hwnd;
        let full = window::is_full_screen(hwnd);
        let maximized = !full
            && (zoomed(hwnd) || (minimized && placement.flags.contains(WPF_RESTORETOMAXIMIZED)));
        let mode = if full {
            WindowMode::FullScreen
        } else if maximized {
            WindowMode::Maximized
        } else {
            WindowMode::Normal
        };
        // A hidden window is in the mode it shows in.
        let mode = window::held_mode(hwnd).filter(|_| !shown).unwrap_or(mode);
        // Where it is, or returns to, in the normal mode.
        let normal = match window::windowed(hwnd) {
            Some(windowed) if full => {
                let on = screens
                    .native_screen(windowed.rcNormalPosition)
                    .cloned()
                    .unwrap_or_else(|| screen.clone());
                let rect = offset(windowed.rcNormalPosition, workspace_offset(hwnd, &on));
                inset(rect, normal_margins)
            }
            _ if !minimized && !maximized && !full => rect,
            _ => inset(
                offset(placement.rcNormalPosition, workspace_offset(hwnd, &screen)),
                normal_margins,
            ),
        };
        let normal_bounds = screens
            .native_screen(normal)
            .unwrap_or(&screen)
            .bounds(normal);
        let mut state = WindowState::new(
            screen.bounds(rect),
            WindowPlacement::new(mode, normal_bounds),
        );
        state.mode = mode;
        state.minimized = minimized;
        state.visible = shown && !minimized;
        // A window hidden while it had the keyboard can stay the foreground
        // one: the user sees nothing take keys there.
        state.focused = foreground && shown;
        if let Some(content) = native_content_bounds(hwnd) {
            state.content_bounds = screen.bounds(content);
            let mut native = nsh_core::desktop::NativeDesktopBounds::default();
            native.x = nsh_core::geometry::ScaledPixels(content.left as f32);
            native.y = nsh_core::geometry::ScaledPixels(content.top as f32);
            native.width = nsh_core::geometry::ScaledPixels((content.right - content.left) as f32);
            native.height = nsh_core::geometry::ScaledPixels((content.bottom - content.top) as f32);
            state.native_content_bounds = Some(native);
        }
        state.display = Some(screen.display.id);
        state.scale_factor = window::dpi(hwnd) as f32 / 96.0;
        Some(state)
    })
}

/// The client area of `hwnd` in native screen pixels.
fn native_content_bounds(hwnd: HWND) -> Option<RECT> {
    let mut client = RECT::default();
    let mut origin = POINT::default();
    // SAFETY: queries with local out values.
    unsafe {
        GetClientRect(hwnd, &mut client).ok()?;
        ClientToScreen(hwnd, &mut origin).ok().ok()?;
    }
    Some(offset(client, (origin.x, origin.y)))
}

fn zoomed(hwnd: HWND) -> bool {
    // SAFETY: a plain query.
    unsafe { IsZoomed(hwnd) }.as_bool()
}

/// The main window's state, into the environment (the engine holds back
/// moves until they settle).
pub(crate) fn report_main(surface: &Surface) {
    let hwnd = surface.hwnd();
    if !top_level(hwnd) {
        return;
    }
    let state = state(hwnd);
    let mut env = surface.environment.get();
    if env.window_state != state {
        env.window_state = state;
        surface.set_environment(env);
    }
}

/// Re-reads the monitors and sends any display change to the engine without
/// reporting the main window's state yet.
pub(crate) fn refresh_displays(surface: &Surface) {
    if refresh() {
        let displays = displays();
        surface.control(|c| c.set_displays(displays));
    }
}

/// The displays changed (or may have): tells the engine, and reports the
/// main window again.
pub(crate) fn displays_changed(surface: &Surface) {
    refresh_displays(surface);
    report_main(surface);
}

/// The mode `hwnd` itself is in: a hidden window may be held for another
/// ([`window::held_mode`]).
fn own_mode(hwnd: HWND) -> WindowMode {
    if window::is_full_screen(hwnd) {
        WindowMode::FullScreen
    } else if zoomed(hwnd) {
        WindowMode::Maximized
    } else {
        WindowMode::Normal
    }
}

fn hidden(hwnd: HWND) -> bool {
    // SAFETY: a plain query.
    !unsafe { IsWindowVisible(hwnd) }.as_bool()
}

/// Hidden window `hwnd` takes `mode` when it shows: Windows maximizes and
/// restores a window by showing it (`ShowWindow`, `SetWindowPlacement`), so
/// the mode waits, and the window's state reads it meanwhile.
fn hold_mode(hwnd: HWND, mode: WindowMode) {
    let held = Some(mode).filter(|mode| *mode != own_mode(hwnd));
    if window::held_mode(hwnd) != held {
        window::hold_mode(hwnd, held);
        window::report_state(hwnd);
    }
}

/// `hwnd` was shown: it takes the mode it was asked for while hidden.
pub(crate) fn enter_held_mode(hwnd: HWND) {
    if let Some(mode) = window::held_mode(hwnd) {
        set_mode(hwnd, mode);
    }
}

/// Puts `hwnd` in `mode` (doing it again changes nothing). A minimized
/// window stays minimized and comes back in that mode; a hidden one stays
/// hidden and shows in it.
pub(crate) fn set_mode(hwnd: HWND, mode: WindowMode) {
    if !top_level(hwnd) {
        return;
    }
    if hidden(hwnd) {
        if let Some(placement) = window::held_placement(hwnd) {
            window::hold_placement(hwnd, Some(WindowPlacement::new(mode, placement.bounds)));
            if mode != WindowMode::Normal {
                window::clear_held_content_size(hwnd, true, true);
            }
        }
        hold_mode(hwnd, mode);
        return;
    }
    window::hold_mode(hwnd, None);
    // SAFETY: plain calls on a live window.
    unsafe {
        if IsIconic(hwnd).as_bool() && mode != WindowMode::FullScreen {
            if let Some(mut placement) = placement_of(hwnd) {
                if mode == WindowMode::Maximized {
                    placement.flags |= WPF_RESTORETOMAXIMIZED;
                } else {
                    placement.flags &= !WPF_RESTORETOMAXIMIZED;
                }
                placement.showCmd = SW_SHOWMINIMIZED.0 as u32;
                let _ = SetWindowPlacement(hwnd, &placement);
            }
            return;
        }
        match mode {
            WindowMode::FullScreen => {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                window::set_full_screen(hwnd, true);
            }
            WindowMode::Maximized => {
                window::set_full_screen(hwnd, false);
                if !zoomed(hwnd) {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
            }
            WindowMode::Normal => {
                window::set_full_screen(hwnd, false);
                if zoomed(hwnd) {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
            }
        }
    }
}

/// Moves and sizes `hwnd` (screen points; a field left out keeps its
/// value), out of full screen and maximized first. A hidden window stays
/// hidden: one in another mode shows in the normal mode with these bounds.
pub(crate) fn set_bounds(hwnd: HWND, frame: &WindowFrame) {
    if !top_level(hwnd) {
        return;
    }
    if frame.x.is_none() && frame.y.is_none() && frame.width.is_none() && frame.height.is_none() {
        return;
    }
    if hidden(hwnd) {
        let Some(state) = state(hwnd) else {
            return;
        };
        // Leaving a mode would show it: the bounds it returns to change,
        // and the normal mode waits for it to show.
        // SAFETY: a plain query.
        let minimized = unsafe { IsIconic(hwnd) }.as_bool();
        if state.mode != WindowMode::Normal || own_mode(hwnd) != WindowMode::Normal || minimized {
            let bounds = moved(state.placement.bounds, frame);
            set_placement(hwnd, WindowPlacement::new(WindowMode::Normal, bounds));
            return;
        }
    }
    restore_normal(hwnd);
    let Some(rect) = window_rect(hwnd) else {
        return;
    };
    let margins = margins(hwnd, rect);
    let visible = inset(rect, margins);
    let native = with_screens(|screens| {
        let current = screen_of(screens, hwnd, visible)?;
        let bounds = moved(current.bounds(visible), frame);
        let target = screens.logical_screen(bounds).unwrap_or(&current);
        Some(target.native_bounds(bounds))
    });
    let Some(native) = native else {
        return;
    };
    let mut flags = SWP_NOZORDER | SWP_NOACTIVATE;
    if frame.x.is_none() && frame.y.is_none() {
        flags |= SWP_NOMOVE;
    }
    place_across_dpi(hwnd, native, margins, flags);
    if hidden(hwnd) {
        window::clear_held_content_size(hwnd, frame.width.is_some(), frame.height.is_some());
        if let Some(placement) = window::held_placement(hwnd) {
            window::hold_placement(
                hwnd,
                Some(WindowPlacement::new(
                    placement.mode,
                    moved(placement.bounds, frame),
                )),
            );
        }
    }
}

/// Restores a visible `hwnd` out of full screen, maximized, or minimized mode
/// into normal mode without activating it (including a minimized window with
/// `WPF_RESTORETOMAXIMIZED`, which needs a second non-activating restore after
/// leaving minimized state).
fn restore_normal(hwnd: HWND) {
    window::set_full_screen(hwnd, false);
    // SAFETY: plain calls on a live window.
    unsafe {
        if zoomed(hwnd) || IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            if zoomed(hwnd) {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
    }
}

/// Places `hwnd` at `native` (visible bounds in physical pixels) with frame
/// `margins`, keeping that size through a DPI change (`PLACING` guard) and
/// re-placing with scaled margins if `hwnd` landed on another DPI scale.
fn place_across_dpi(hwnd: HWND, native: RECT, margins: Margins, flags: SET_WINDOW_POS_FLAGS) {
    let dpi = window::dpi(hwnd);
    place_at(hwnd, outset(native, margins), flags);
    // Moved onto a monitor of another scale: the frame around the content
    // is drawn at the new scale, so it is placed again with its margins
    // scaled (the compositor's frame bounds follow a moment later).
    let now = window::dpi(hwnd);
    if now != dpi
        && let Some(rect) = window_rect(hwnd)
    {
        let scale = |v: i32| (v as f32 * now as f32 / dpi as f32).round() as i32;
        let (l, t, r, b) = margins;
        let target = outset(native, (scale(l), scale(t), scale(r), scale(b)));
        if target != rect {
            place_at(hwnd, target, flags);
        }
    }
}

/// Pure target outer-rect calculation from a window's visible native rect and
/// DWM margins within `screens`: returns `None` when `frame` moves the window
/// onto a display of a different DPI scale.
pub(crate) fn target_outer_rect_same_scale_in(
    screens: &Screens,
    current: &Screen,
    visible: RECT,
    margins: Margins,
    frame: &WindowFrame,
) -> Option<RECT> {
    let bounds = moved(current.bounds(visible), frame);
    let target = screens.logical_screen(bounds).unwrap_or(current);
    if (target.scale - current.scale).abs() > 1e-4 {
        return None;
    }
    Some(outset(target.native_bounds(bounds), margins))
}

/// The outer window rectangle `hwnd` would take after `frame` (native pixels,
/// including invisible DWM frame margins) when `frame` keeps `hwnd` on its
/// current DPI scale; returns `None` if `frame` moves `hwnd` to a display of a
/// different scale so `prepare_growth` skips pre-rendering for cross-DPI moves.
pub(crate) fn target_outer_rect_same_scale(hwnd: HWND, frame: &WindowFrame) -> Option<RECT> {
    if !top_level(hwnd) {
        return None;
    }
    let rect = window_rect(hwnd)?;
    let margins = margins(hwnd, rect);
    let visible = inset(rect, margins);
    with_screens(|screens| {
        let current = screen_of(screens, hwnd, visible)?;
        target_outer_rect_same_scale_in(screens, &current, visible, margins, frame)
    })
}

/// `SetWindowPos` to `target`, keeping that size through a change of scale
/// ([`placing`]).
fn place_at(hwnd: HWND, target: RECT, flags: SET_WINDOW_POS_FLAGS) {
    let previous = PLACING.with(|p| p.replace(hwnd.0 as isize));
    // SAFETY: a plain call on a live window; SWP_NOZORDER keeps its level.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            None,
            target.left,
            target.top,
            target.right - target.left,
            target.bottom - target.top,
            flags,
        )
    };
    PLACING.with(|p| p.set(previous));
}

/// `bounds` with what `frame` gives.
pub(crate) fn moved(mut bounds: Bounds<Points>, frame: &WindowFrame) -> Bounds<Points> {
    let finite = |v: Option<Points>| v.filter(|v| v.0.is_finite());
    let positive = |v: Option<Points>| finite(v).filter(|v| v.0 >= 1.0);
    if let Some(x) = finite(frame.x) {
        bounds.origin.x = x;
    }
    if let Some(y) = finite(frame.y) {
        bounds.origin.y = y;
    }
    if let Some(w) = positive(frame.width) {
        bounds.size.width = w;
    }
    if let Some(h) = positive(frame.height) {
        bounds.size.height = h;
    }
    bounds
}

/// Puts `hwnd` in `placement`'s mode with its normal bounds (already
/// fitted on the displays by the core). A hidden window stays hidden and
/// shows in that placement.
pub(crate) fn set_placement(hwnd: HWND, placement: WindowPlacement) {
    apply_placement(hwnd, placement, true);
}

fn apply_placement(hwnd: HWND, placement: WindowPlacement, clear_content_size: bool) {
    if !top_level(hwnd) {
        return;
    }
    // Moved to a monitor of another scale, Windows rescales it
    // (`WM_DPICHANGED`), even hidden: place it again at the new scale.
    let dpi = window::dpi(hwnd);
    place(hwnd, placement);
    if window::dpi(hwnd) != dpi {
        place(hwnd, placement);
    }
    if clear_content_size {
        window::clear_held_content_size(hwnd, true, true);
    }
    window::hold_placement(hwnd, hidden(hwnd).then_some(placement));
}

fn place(hwnd: HWND, placement: WindowPlacement) {
    let Some(mut native) = placement_of(hwnd) else {
        return;
    };
    let Some(normal) = with_screens(|screens| {
        let screen = screens.logical_screen(placement.bounds)?.clone();
        let rect = outset(screen.native_bounds(placement.bounds), normal_margins(hwnd));
        let workspace = workspace_offset(hwnd, &screen);
        Some(offset(rect, (-workspace.0, -workspace.1)))
    }) else {
        return;
    };
    // SAFETY: plain calls on a live window.
    unsafe {
        let visible = IsWindowVisible(hwnd).as_bool();
        let full = window::is_full_screen(hwnd);
        native.flags = WINDOWPLACEMENT_FLAGS(0);
        native.rcNormalPosition = normal;
        if !visible {
            // The bounds now, the mode when it shows.
            if full {
                native.showCmd = SW_SHOWNORMAL.0 as u32;
                window::set_windowed(hwnd, native);
            } else {
                native.showCmd = SW_HIDE.0 as u32;
                let _ = SetWindowPlacement(hwnd, &native);
            }
            hold_mode(hwnd, placement.mode);
            return;
        }
        window::hold_mode(hwnd, None);
        native.showCmd = match placement.mode {
            WindowMode::Maximized => SW_SHOWMAXIMIZED,
            _ => SW_SHOWNORMAL,
        }
        .0 as u32;
        match placement.mode {
            WindowMode::FullScreen if full => {
                // Back to these bounds when it leaves full screen.
                native.showCmd = SW_SHOWNORMAL.0 as u32;
                window::set_windowed(hwnd, native);
            }
            WindowMode::FullScreen => {
                native.showCmd = SW_SHOWNORMAL.0 as u32;
                let _ = SetWindowPlacement(hwnd, &native);
                window::set_full_screen(hwnd, true);
            }
            _ => {
                if full {
                    window::set_windowed(hwnd, native);
                    window::set_full_screen(hwnd, false);
                }
                let _ = SetWindowPlacement(hwnd, &native);
            }
        }
    }
}

/// Centers the window at its normal size on the requested or current display.
pub(crate) fn center(hwnd: HWND, display: Option<DisplayId>) {
    let Some(state) = state(hwnd) else {
        return;
    };
    let size = state.placement.bounds.size;
    let target = with_screens(|screens| {
        let screen = display
            .and_then(|id| screens.by_id(id))
            .or_else(|| state.display.and_then(|id| screens.by_id(id)))
            .cloned()
            .or_else(|| visible_rect(hwnd).and_then(|rect| screen_of(screens, hwnd, rect)))?;
        let area = screen.display.visible_bounds;
        let centered = Bounds::new(
            point(
                area.origin.x + (area.size.width - size.width) / 2.0,
                area.origin.y + (area.size.height - size.height) / 2.0,
            ),
            size,
        );
        Some((centered, screen.native_bounds(centered)))
    });
    let Some((centered, native)) = target else {
        return;
    };
    if hidden(hwnd) {
        // Restoring a hidden window with ShowWindow would make it visible.
        apply_placement(
            hwnd,
            WindowPlacement::new(WindowMode::Normal, centered),
            false,
        );
    } else {
        restore_normal(hwnd);
        place_across_dpi(
            hwnd,
            native,
            normal_margins(hwnd),
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

fn opening_level(hwnd: HWND) -> WindowLevel {
    window::shell(hwnd).map_or(WindowLevel::Normal, |shell| shell.attrs().level)
}

fn uses_full_display(level: WindowLevel) -> bool {
    matches!(level, WindowLevel::AboveDock | WindowLevel::ScreenSaver)
}

fn opening_area(display: &Display, level: WindowLevel) -> Bounds<Points> {
    if uses_full_display(level) {
        display.bounds
    } else {
        display.visible_bounds
    }
}

fn monitor_area_for_level(monitor: RECT, work: RECT, level: WindowLevel) -> RECT {
    if uses_full_display(level) {
        monitor
    } else {
        work
    }
}

/// The monitor rectangle `hwnd` is clamped to when resizing its content
/// (pixels): the full display for taskbar-covering levels (`AboveDock`,
/// `ScreenSaver`), else the work area (matching [`opening_area`]).
pub(crate) fn resize_area_of(hwnd: HWND) -> Option<RECT> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain calls with a local out value.
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info).as_bool()
    }
    .then(|| monitor_area_for_level(info.rcMonitor, info.rcWork, opening_level(hwnd)))
}

/// The outer rectangle (pixels) that a window with content `content`
/// (points) gets with its visible top left corner at `origin` (screen
/// points; what shows of it centered on `center_on`'s area, a rectangle in
/// points, without it) on the display there, its frame `frame` pixels (left,
/// top, right, bottom) at that display's scale, of which `hidden` do not
/// show ([`visible_rect`]): what opening a window asks for. When
/// `full_display` is true (`WindowLevel::AboveDock` / `ScreenSaver`), the
/// full display bounds are used instead of the work area so overlays can
/// cover the taskbar.
pub(crate) fn opening_rect(
    content: nsh_core::geometry::Size<Points>,
    origin: Option<nsh_core::geometry::Point<Points>>,
    center_on: Option<Bounds<Points>>,
    display: Option<DisplayId>,
    level: WindowLevel,
    frame: impl Fn(f32) -> (Margins, Margins),
) -> Option<RECT> {
    with_screens(|screens| {
        let screen = match (origin, center_on, display) {
            (Some(at), ..) => screens.logical_screen(Bounds::new(at, content)),
            (None, Some(area), _) => screens.logical_screen(area),
            (None, None, Some(id)) => screens.by_id(id),
            (None, None, None) => None,
        }
        .or(display.and_then(|id| screens.by_id(id)))
        .or(screens.primary())?;
        let (extents, hidden) = frame(screen.scale);
        // The frame that shows, in points.
        let shown = |a: i32, b: i32| Points((a - b).max(0) as f32 / screen.scale);
        let (l, t) = (shown(extents.0, hidden.0), shown(extents.1, hidden.1));
        let (r, b) = (shown(extents.2, hidden.2), shown(extents.3, hidden.3));
        // An opening window stays inside its available area: one
        // larger than it is shrunk ([`fit_size`]) and an origin that would
        // put an edge off it moved in (the first window comes at the hidden
        // host's size and origin, which a small or scaled display has no
        // room for).
        let work = opening_area(&screen.display, level);
        let content = fit_size(content, work.size, (l, t, r, b));
        let (outer_w, outer_h) = (l + content.width + r, t + content.height + b);
        let area = center_on.unwrap_or(work);
        let at = match origin {
            Some(at) => {
                let keep = |v: Points, start: Points, room: Points, size: Points| {
                    Points(v.0.min(start.0 + room.0 - size.0).max(start.0))
                };
                point(
                    keep(at.x, work.origin.x, work.size.width, outer_w),
                    keep(at.y, work.origin.y, work.size.height, outer_h),
                )
            }
            None => point(
                area.origin.x + (area.size.width - outer_w) / 2.0,
                area.origin.y + (area.size.height - outer_h) / 2.0,
            ),
        };
        let inner = screen.native_bounds(Bounds::new(point(at.x + l, at.y + t), content));
        Some(outset(inner, extents))
    })
}

/// `content` (points) shrunk where it and its shown frame `frame` (left,
/// top, right, bottom points) are larger than a work area of `area`.
fn fit_size(
    content: nsh_core::geometry::Size<Points>,
    area: nsh_core::geometry::Size<Points>,
    (l, t, r, b): (Points, Points, Points, Points),
) -> nsh_core::geometry::Size<Points> {
    let fit = |v: Points, room: Points| Points(v.0.min((room.0).max(1.0)));
    nsh_core::geometry::size(
        fit(content.width, area.width - l - r),
        fit(content.height, area.height - t - b),
    )
}

/// Opens `hwnd`, sized to `content` points where the system placed it,
/// centered on its display's work area (and fitted to it) instead when it
/// does not fit there: the first window takes the size of the host it is
/// made from, which a small or scaled display does not have room for.
pub(crate) fn open_in_work_area(hwnd: HWND, content: nsh_core::geometry::Size<Points>) {
    let Some(rect) = visible_rect(hwnd) else {
        return;
    };
    let fits = with_screens(|screens| {
        let screen = screen_of(screens, hwnd, rect)?;
        let shown = screen.bounds(rect);
        let area = opening_area(&screen.display, opening_level(hwnd));
        let inside = shown.origin.x >= area.origin.x
            && shown.origin.y >= area.origin.y
            && shown.origin.x + shown.size.width <= area.origin.x + area.size.width
            && shown.origin.y + shown.size.height <= area.origin.y + area.size.height;
        Some((inside, screen.display.id))
    });
    if let Some((false, display)) = fits {
        open_at(hwnd, content, None, None, Some(display));
    }
}

/// Sizes `hwnd` to a content of `content` points and places it at `origin`
/// (screen points), centered on `center_on` (screen points) or on the
/// work area of `display` (else the primary one's): what opening a window
/// asks for.
pub(crate) fn open_at(
    hwnd: HWND,
    content: nsh_core::geometry::Size<Points>,
    origin: Option<nsh_core::geometry::Point<Points>>,
    center_on: Option<Bounds<Points>>,
    display: Option<DisplayId>,
) {
    let level = opening_level(hwnd);
    // Twice: moved to a monitor of another scale, the window is scaled
    // with it (`WM_DPICHANGED`); the second time it is at the scale its
    // size is reckoned in.
    for _ in 0..2 {
        let scale = window::dpi(hwnd) as f32 / 96.0;
        let extents = window::frame_extents(hwnd);
        let hidden = normal_margins(hwnd);
        let frame = |at: f32| {
            let k = at / scale;
            let e = |(l, t, r, b): Margins| {
                let e = |v: i32| (v as f32 * k).round() as i32;
                (e(l), e(t), e(r), e(b))
            };
            (e(extents), e(hidden))
        };
        let Some(rect) = opening_rect(content, origin, center_on, display, level, frame) else {
            return;
        };
        // SAFETY: a plain call on a live window.
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                None,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
    }
}

/// Sizes `hwnd` to a content of `content` points where it is.
pub(crate) fn size_content(hwnd: HWND, content: nsh_core::geometry::Size<Points>) {
    let scale = window::dpi(hwnd) as f32 / 96.0;
    window::fit_content(
        hwnd,
        (
            (content.width.0 * scale).round() as i32,
            (content.height.0 * scale).round() as i32,
        ),
    );
}

/// The bounds of `hwnd` in screen points, if it is on a display.
pub(crate) fn bounds_of(hwnd: HWND) -> Option<Bounds<Points>> {
    let rect = visible_rect(hwnd)?;
    with_screens(|screens| Some(screen_of(screens, hwnd, rect)?.bounds(rect)))
}

/// `rect` (screen pixels) in screen points, converted on the monitor with
/// most of it: a tray icon's, whose taskbar may be on another monitor than
/// the app's window.
pub(crate) fn screen_bounds(rect: RECT) -> Option<Bounds<Points>> {
    with_screens(|screens| Some(screens.native_screen(rect)?.bounds(rect)))
}

#[cfg(test)]
mod tests {
    use nsh_core::geometry::{point, px, size};

    use super::*;

    #[test]
    fn windows_above_the_taskbar_can_open_across_the_whole_display() {
        let origin = point(px(0.0), px(0.0));
        let full = Bounds::new(origin, size(px(1920.0), px(1080.0)));
        let work = Bounds::new(origin, size(px(1920.0), px(1040.0)));
        let display = Display::new(DisplayId(1), full, work, true);

        assert_eq!(opening_area(&display, WindowLevel::Normal), work);
        assert_eq!(opening_area(&display, WindowLevel::AboveDock), full);
        assert_eq!(opening_area(&display, WindowLevel::ScreenSaver), full);

        let full_px = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let work_px = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert_eq!(
            monitor_area_for_level(full_px, work_px, WindowLevel::Normal),
            work_px
        );
        assert_eq!(
            monitor_area_for_level(full_px, work_px, WindowLevel::AboveDock),
            full_px
        );
        assert_eq!(
            monitor_area_for_level(full_px, work_px, WindowLevel::ScreenSaver),
            full_px
        );
    }

    #[test]
    fn a_window_larger_than_the_work_area_is_fitted_to_it() {
        let frame = (px(8.0), px(31.0), px(8.0), px(8.0));
        // 1920x1080 at 150%: a 1280x688 point work area.
        let area = size(px(1280.0), px(688.0));
        let fitted = fit_size(size(px(1200.0), px(800.0)), area, frame);
        assert_eq!(fitted, size(px(1200.0), px(649.0)));
        let small = size(px(480.0), px(360.0));
        assert_eq!(
            fit_size(small, area, frame),
            small,
            "one that fits keeps its size"
        );
    }

    #[test]
    fn bounds_change_by_the_fields_given() {
        let start = Bounds::new(point(px(10.0), px(20.0)), size(px(300.0), px(200.0)));
        let frame = WindowFrame {
            width: Some(px(500.0)),
            ..Default::default()
        };
        let next = moved(start, &frame);
        assert_eq!(next.origin, start.origin);
        assert_eq!(next.size, size(px(500.0), px(200.0)));
        let frame = WindowFrame {
            x: Some(px(-40.0)),
            height: Some(px(f32::NAN)),
            ..Default::default()
        };
        let next = moved(start, &frame);
        assert_eq!(next.origin.x, px(-40.0));
        assert_eq!(next.size.height, px(200.0), "not a number keeps the height");
        let frame = WindowFrame {
            width: Some(px(0.0)),
            ..Default::default()
        };
        assert_eq!(moved(start, &frame).size.width, px(300.0));
    }

    /// While `set_bounds` places a window, the rectangle `WM_DPICHANGED`
    /// suggests (the size it was given, scaled once more) is not taken
    /// (#5850); a change of scale of the system's own keeps taking it.
    #[test]
    fn a_window_being_placed_keeps_its_size_through_a_change_of_scale() {
        if crate::gfx::get().is_err() {
            return;
        }
        let surface = Surface::new(Default::default());
        let hwnd =
            window::create(&surface, "NSH dpi change test", (300, 200), None, false).unwrap();
        let before = window_rect(hwnd).unwrap();
        let suggested = RECT {
            left: before.left,
            top: before.top,
            right: before.left + (before.right - before.left) * 3 / 2,
            bottom: before.top + (before.bottom - before.top) * 3 / 2,
        };
        let send = || {
            // SAFETY: the test's own window; `lparam` points at a live RECT.
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_DPICHANGED,
                    Some(windows::Win32::Foundation::WPARAM(144 | (144 << 16))),
                    Some(windows::Win32::Foundation::LPARAM(
                        &suggested as *const RECT as isize,
                    )),
                )
            };
        };
        PLACING.with(|p| p.set(hwnd.0 as isize));
        send();
        PLACING.with(|p| p.set(0));
        let placed = window_rect(hwnd).unwrap();
        send();
        let system = window_rect(hwnd).unwrap();
        // SAFETY: the test's own window.
        let _ = unsafe { DestroyWindow(hwnd) };
        assert_eq!(placed, before, "kept the size it was placed at");
        assert_eq!(
            system, suggested,
            "a move of the system's takes the suggestion"
        );
    }

    #[test]
    fn dpi_changed_reports_main_window_state_once_after_resize() {
        if crate::gfx::get().is_err() {
            return;
        }
        let surface = Surface::new(Default::default());
        let hwnd =
            window::create(&surface, "NSH dpi report test", (400, 300), None, false).unwrap();
        let before = window_rect(hwnd).unwrap();
        let real = Screens::read();
        let seed_stale = || {
            let mut stale = real.clone();
            for screen in &mut stale.0 {
                screen.scale *= 1.5;
            }
            SCREENS.with(|s| *s.borrow_mut() = Some(stale));
            report_main(&surface);
        };
        let suggested = RECT {
            left: before.left,
            top: before.top,
            right: before.left + (before.right - before.left) * 3 / 2,
            bottom: before.top + (before.bottom - before.top) * 3 / 2,
        };
        let send = |rect: &RECT| {
            // SAFETY: the test's own window; lparam points at a live RECT.
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_DPICHANGED,
                    Some(windows::Win32::Foundation::WPARAM(96 | (96 << 16))),
                    Some(windows::Win32::Foundation::LPARAM(
                        rect as *const RECT as isize,
                    )),
                )
            };
        };

        // Moving to a new scale with SetWindowPos must report once, at the new
        // rectangle and refreshed scale (never an intermediate old-rect report).
        seed_stale();
        surface.record_environments();
        send(&suggested);
        let reports = surface.take_environments();
        let expected_after_resize = state(hwnd);
        assert_eq!(reports.len(), 1, "expected one report, got {reports:?}");
        assert_eq!(reports[0].window_state, expected_after_resize);

        // When SetWindowPos is skipped (PLACING), WM_DPICHANGED still reports once.
        seed_stale();
        surface.take_environments();
        PLACING.with(|p| p.set(hwnd.0 as isize));
        send(&before);
        PLACING.with(|p| p.set(0));
        let skipped_reports = surface.take_environments();
        let expected_skipped = state(hwnd);
        assert_eq!(
            skipped_reports.len(),
            1,
            "expected one report when resize is skipped, got {skipped_reports:?}"
        );
        assert_eq!(skipped_reports[0].window_state, expected_skipped);

        // SAFETY: the test's own window.
        let _ = unsafe { DestroyWindow(hwnd) };
        refresh();
    }

    /// An unshown window's compositor frame is its whole rectangle, not
    /// evidence that it has no invisible border.
    #[test]
    fn an_unshown_window_does_not_use_the_compositors_empty_frame() {
        if crate::gfx::get().is_err() {
            return;
        }
        let surface = Surface::new(Default::default());
        let hwnd =
            window::create(&surface, "NSH unshown frame test", (300, 200), None, false).unwrap();
        assert!(hidden(hwnd), "the window was shown");
        let rect = window_rect(hwnd).unwrap();
        assert_eq!(frame_margins(hwnd, rect), None);
        let visible = visible_rect(hwnd).unwrap();
        let expected = crate::chrome::invisible_frame(hwnd);
        assert_eq!(
            (
                visible.left - rect.left,
                visible.top - rect.top,
                rect.right - visible.right,
                rect.bottom - visible.bottom,
            ),
            expected
        );
        // SAFETY: the test's own window.
        let _ = unsafe { DestroyWindow(hwnd) };
    }

    /// A placement given before the first show is the one the shown window
    /// has, visible borders included.
    #[test]
    fn a_window_placed_while_hidden_shows_at_the_bounds_asked_for() {
        if crate::gfx::get().is_err() {
            return;
        }
        let surface = Surface::new(Default::default());
        let hwnd = window::create(
            &surface,
            "NSH hidden placement test",
            (300, 200),
            None,
            false,
        )
        .unwrap();
        let bounds = Bounds::new(point(px(120.0), px(90.0)), size(px(360.0), px(240.0)));
        set_placement(hwnd, WindowPlacement::new(WindowMode::Normal, bounds));
        assert!(hidden(hwnd), "the window was shown");
        window::show(hwnd);
        let got = state(hwnd).unwrap().placement.bounds;
        assert!(
            (got.size.width.0 - bounds.size.width.0).abs() < 1.0
                && (got.size.height.0 - bounds.size.height.0).abs() < 1.0
                && (got.origin.x.0 - bounds.origin.x.0).abs() < 1.0
                && (got.origin.y.0 - bounds.origin.y.0).abs() < 1.0,
            "shown at {got:?}, asked for {bounds:?}"
        );

        crate::shell::request(hwnd, &nsh_core::desktop::WindowRequest::Hide);
        set_placement(hwnd, WindowPlacement::new(WindowMode::Normal, bounds));
        crate::shell::request(
            hwnd,
            &nsh_core::desktop::WindowRequest::SetContentSize {
                width: None,
                height: Some(px(120.0)),
            },
        );
        assert!(hidden(hwnd));
        window::show(hwnd);
        let fitted = state(hwnd).unwrap();
        assert!((fitted.content_bounds.size.height.0 - 120.0).abs() < 1.0);
        assert!((fitted.bounds.origin.y.0 - 90.0).abs() < 1.0);
        // SAFETY: the test's own window.
        let _ = unsafe { DestroyWindow(hwnd) };
    }

    /// Windows changes a window's mode by showing it: a hidden window keeps
    /// hidden, reads the mode asked for and takes it when it shows.
    #[test]
    fn a_hidden_window_stays_hidden_in_the_mode_asked_for() {
        if crate::gfx::get().is_err() {
            return;
        }
        let surface = Surface::new(Default::default());
        let hwnd =
            window::create(&surface, "NSH hidden mode test", (300, 200), None, false).unwrap();
        let read = || {
            assert!(hidden(hwnd), "the window was shown");
            state(hwnd).unwrap()
        };
        assert_eq!(read().mode, WindowMode::Normal);
        set_mode(hwnd, WindowMode::Maximized);
        assert_eq!(read().mode, WindowMode::Maximized);
        assert_eq!(read().placement.mode, WindowMode::Maximized);
        assert_eq!(own_mode(hwnd), WindowMode::Normal, "it waits for the show");
        // Bounds are the normal mode's.
        let frame = WindowFrame {
            width: Some(px(420.0)),
            ..Default::default()
        };
        set_bounds(hwnd, &frame);
        assert_eq!(read().mode, WindowMode::Normal);
        assert!((read().placement.bounds.size.width.0 - 420.0).abs() < 1.0);
        set_mode(hwnd, WindowMode::FullScreen);
        assert_eq!(read().mode, WindowMode::FullScreen);
        let bounds = Bounds::new(point(px(120.0), px(90.0)), size(px(360.0), px(240.0)));
        set_placement(hwnd, WindowPlacement::new(WindowMode::Maximized, bounds));
        assert_eq!(read().mode, WindowMode::Maximized);
        set_mode(hwnd, WindowMode::Normal);
        let state = read();
        assert_eq!(state.mode, WindowMode::Normal);
        assert_eq!(window::held_mode(hwnd), None);
        assert!((state.placement.bounds.size.width.0 - 360.0).abs() < 1.0);
        assert!((state.placement.bounds.origin.x.0 - 120.0).abs() < 1.0);
        // SAFETY: the test's own window.
        let _ = unsafe { DestroyWindow(hwnd) };
    }

    #[test]
    fn centering_a_hidden_maximized_window_updates_its_normal_placement() {
        if crate::gfx::get().is_err() {
            return;
        }
        let surface = Surface::new(Default::default());
        let hwnd = window::create(&surface, "NSH center test", (360, 240), None, false).unwrap();
        let display = displays()
            .into_iter()
            .find(|display| display.primary)
            .unwrap();
        let area = display.visible_bounds;
        let initial = Bounds::new(area.origin, size(px(360.0), px(240.0)));
        set_placement(hwnd, WindowPlacement::new(WindowMode::Maximized, initial));
        assert_eq!(state(hwnd).unwrap().mode, WindowMode::Maximized);
        center(hwnd, Some(display.id));
        assert!(hidden(hwnd));
        let placed = state(hwnd).unwrap().placement;
        assert_eq!(placed.mode, WindowMode::Normal);
        let bounds = placed.bounds;
        assert!((bounds.size.width.0 - 360.0).abs() < 1.0);
        assert!((bounds.size.height.0 - 240.0).abs() < 1.0);
        let x = area.origin.x.0 + (area.size.width.0 - 360.0) / 2.0;
        let y = area.origin.y.0 + (area.size.height.0 - 240.0) / 2.0;
        assert!((bounds.origin.x.0 - x).abs() < 1.0);
        assert!((bounds.origin.y.0 - y).abs() < 1.0);
        // SAFETY: the test's own window.
        let _ = unsafe { DestroyWindow(hwnd) };
    }

    #[test]
    fn centering_a_minimized_maximized_window_restores_normal_mode() {
        if crate::gfx::get().is_err() {
            return;
        }
        let surface = Surface::new(Default::default());
        let hwnd = window::create(
            &surface,
            "NSH center minimized maximized test",
            (360, 240),
            None,
            false,
        )
        .unwrap();
        let display = displays()
            .into_iter()
            .find(|display| display.primary)
            .unwrap();
        let area = display.visible_bounds;
        let initial = Bounds::new(area.origin, size(px(360.0), px(240.0)));
        set_placement(hwnd, WindowPlacement::new(WindowMode::Normal, initial));
        // SAFETY: the test's own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        set_mode(hwnd, WindowMode::Maximized);
        assert!(zoomed(hwnd));
        // SAFETY: the test's own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWMINNOACTIVE);
        }
        let before = state(hwnd).unwrap();
        assert!(before.minimized);
        assert_eq!(before.mode, WindowMode::Maximized);

        center(hwnd, None);

        assert!(!zoomed(hwnd));
        let after = state(hwnd).unwrap();
        assert!(!after.minimized);
        assert_eq!(after.mode, WindowMode::Normal);
        assert_eq!(after.placement.mode, WindowMode::Normal);
        let bounds = after.bounds;
        let x = area.origin.x.0 + (area.size.width.0 - 360.0) / 2.0;
        let y = area.origin.y.0 + (area.size.height.0 - 240.0) / 2.0;
        let near = |a: f32, b: f32| (a - b).abs() < 1.0;
        assert!(
            near(bounds.size.width.0, 360.0)
                && near(bounds.size.height.0, 240.0)
                && near(bounds.origin.x.0, x)
                && near(bounds.origin.y.0, y),
            "centered at {bounds:?}, not 360x240 at ({x}, {y}); before: {:?}, after: {:?}",
            before.placement.bounds,
            after.placement.bounds,
        );
        // SAFETY: the test's own window.
        let _ = unsafe { DestroyWindow(hwnd) };
    }

    #[test]
    fn a_window_placed_on_a_monitor_of_another_scale_keeps_its_size() {
        if crate::gfx::get().is_err() {
            return;
        }
        use windows::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
        };
        // Per-monitor aware, as the app is (`app.rs`).
        // SAFETY: a plain call; the context is put back below.
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        refresh();
        let surface = Surface::new(Default::default());
        let hwnd = window::create(
            &surface,
            "NSH placement scale test",
            (300, 200),
            None,
            false,
        )
        .unwrap();
        let start = window::dpi(hwnd);
        let other = displays().into_iter().find(|display| {
            let at = display.visible_bounds;
            let probe = Bounds::new(at.origin, size(px(1.0), px(1.0)));
            with_screens(|screens| screens.logical_screen(probe).map(|s| s.scale))
                .is_some_and(|scale| (scale * 96.0).round() as u32 != start)
        });
        if let Some(display) = other {
            let area = display.visible_bounds;
            let bounds = Bounds::new(
                point(area.origin.x + px(40.0), area.origin.y + px(40.0)),
                size(px(434.0), px(287.0)),
            );
            let placed = |label: &str| {
                let state = state(hwnd).unwrap();
                assert_ne!(window::dpi(hwnd), start, "{label}: the window did not move");
                let got = state.placement.bounds;
                assert!(
                    (got.size.width.0 - bounds.size.width.0).abs() < 1.0
                        && (got.size.height.0 - bounds.size.height.0).abs() < 1.0
                        && (got.origin.x.0 - bounds.origin.x.0).abs() < 1.0
                        && (got.origin.y.0 - bounds.origin.y.0).abs() < 1.0,
                    "{label}: placed at {got:?}, asked for {bounds:?}"
                );
            };
            set_placement(hwnd, WindowPlacement::new(WindowMode::Normal, bounds));
            assert!(hidden(hwnd), "the window was shown");
            placed("hidden");
            // SAFETY: the test's own window.
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            placed("shown");
            let home = Bounds::new(point(px(40.0), px(40.0)), size(px(434.0), px(287.0)));
            set_placement(hwnd, WindowPlacement::new(WindowMode::Normal, home));
            assert_eq!(window::dpi(hwnd), start);
            let got = state(hwnd).unwrap().placement.bounds;
            assert!(
                (got.size.width.0 - 434.0).abs() < 1.0 && (got.size.height.0 - 287.0).abs() < 1.0,
                "back: placed at {got:?}"
            );

            center(hwnd, Some(display.id));
            let centered = state(hwnd).unwrap();
            assert_eq!(centered.display, Some(display.id));
            let got = centered.placement.bounds;
            assert!((got.size.width.0 - 434.0).abs() < 1.0);
            assert!((got.size.height.0 - 287.0).abs() < 1.0);
            let x = area.origin.x.0 + (area.size.width.0 - 434.0) / 2.0;
            let y = area.origin.y.0 + (area.size.height.0 - 287.0) / 2.0;
            assert!((got.origin.x.0 - x).abs() < 1.0);
            assert!((got.origin.y.0 - y).abs() < 1.0);
        }
        // SAFETY: the test's own window.
        unsafe {
            let _ = DestroyWindow(hwnd);
            SetThreadDpiAwarenessContext(previous);
        }
        refresh();
    }

    #[test]
    fn restore_normal_restores_maximized_and_minimized_from_maximized_without_activating() {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, SetActiveWindow};

        let surface = Surface::new(Default::default());
        let other = window::create(
            &surface,
            "NSH restore_normal active",
            (240, 180),
            None,
            false,
        )
        .unwrap();
        let hwnd =
            window::create(&surface, "NSH restore_normal test", (320, 240), None, false).unwrap();
        // SAFETY: plain Win32 window state transitions on this test's own windows.
        unsafe {
            let _ = ShowWindow(other, SW_SHOW);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            assert!(zoomed(hwnd));
            let _ = SetActiveWindow(other);
            let active_before = GetActiveWindow();
            assert_eq!(
                active_before, other,
                "control window must be active before restoring maximized window"
            );
            restore_normal(hwnd);
            assert!(!zoomed(hwnd), "maximized window must return to normal");
            assert!(!IsIconic(hwnd).as_bool());
            assert_eq!(
                GetActiveWindow(),
                active_before,
                "restoring maximized window must not steal active window"
            );

            // Minimize from maximized (sets WPF_RESTORETOMAXIMIZED).
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
            assert!(IsIconic(hwnd).as_bool());
            let _ = SetActiveWindow(other);
            let active_before = GetActiveWindow();
            assert_eq!(
                active_before, other,
                "control window must be active before restoring minimized window"
            );
            restore_normal(hwnd);
            assert!(
                !IsIconic(hwnd).as_bool(),
                "minimized window must leave minimized state"
            );
            assert!(
                !zoomed(hwnd),
                "minimized-from-maximized window must also leave maximized state"
            );
            assert_eq!(
                GetActiveWindow(),
                active_before,
                "restoring minimized-from-maximized window must not steal active window"
            );

            let _ = DestroyWindow(hwnd);
            let _ = DestroyWindow(other);
        }
    }

    #[test]
    fn hidden_set_content_size_preserves_fitted_size_when_shown() {
        let app = crate::AppView::new(None, Default::default()).unwrap();
        let hwnd = app.hwnd();
        let area = work_area_of(hwnd)
            .and_then(|work| with_screens(|s| Some(s.0.first()?.bounds(work))))
            .unwrap_or_else(|| {
                Bounds::new(point(px(100.0), px(100.0)), size(px(1200.0), px(800.0)))
            });
        let initial = Bounds::new(
            point(px(area.origin.x.0 + 40.0), px(area.origin.y.0 + 40.0)),
            size(px(400.0), px(300.0)),
        );
        set_placement(hwnd, WindowPlacement::new(WindowMode::Normal, initial));
        assert!(window::held_placement(hwnd).is_some());

        // Sequential axis requests (width then height) both survive show.
        crate::shell::request(
            hwnd,
            &nsh_core::desktop::WindowRequest::SetContentSize {
                width: Some(px(520.0)),
                height: None,
            },
        );
        crate::shell::request(
            hwnd,
            &nsh_core::desktop::WindowRequest::SetContentSize {
                width: None,
                height: Some(px(260.0)),
            },
        );
        assert_eq!(
            window::held_content_size(hwnd),
            (Some(px(520.0)), Some(px(260.0)))
        );
        window::show(hwnd);
        let shown = state(hwnd).unwrap();
        assert!(
            (shown.content_bounds.size.width.0 - 520.0).abs() < 1.0
                && (shown.content_bounds.size.height.0 - 260.0).abs() < 1.0,
            "shown content {:?} must preserve fitted 520x260",
            shown.content_bounds.size
        );
        assert_eq!(window::held_content_size(hwnd), (None, None));

        // Near the bottom of the work area, height-only growth shifts origin upward on show.
        crate::shell::request(hwnd, &nsh_core::desktop::WindowRequest::Hide);
        let near_bottom = Bounds::new(
            point(
                px(area.origin.x.0 + 40.0),
                px(area.origin.y.0 + area.size.height.0 - 150.0),
            ),
            size(px(360.0), px(140.0)),
        );
        set_placement(hwnd, WindowPlacement::new(WindowMode::Normal, near_bottom));
        crate::shell::request(
            hwnd,
            &nsh_core::desktop::WindowRequest::SetContentSize {
                width: None,
                height: Some(px(240.0)),
            },
        );
        window::show(hwnd);
        let shown_shifted = state(hwnd).unwrap();
        assert!(
            shown_shifted.bounds.origin.y.0 < near_bottom.origin.y.0
                && (shown_shifted.content_bounds.size.height.0 - 240.0).abs() < 1.0,
            "shown shifted state {:?} / content {:?} must shift up and keep 240pt height",
            shown_shifted.bounds,
            shown_shifted.content_bounds.size
        );

        // A hidden window held in Maximized mode ignores SetContentSize, keeping mode and normal bounds.
        crate::shell::request(hwnd, &nsh_core::desktop::WindowRequest::Hide);
        let held_max = WindowPlacement::new(WindowMode::Maximized, initial);
        set_placement(hwnd, held_max);
        crate::shell::request(
            hwnd,
            &nsh_core::desktop::WindowRequest::SetContentSize {
                width: Some(px(500.0)),
                height: Some(px(500.0)),
            },
        );
        assert_eq!(window::held_placement(hwnd), Some(held_max));
        assert_eq!(window::held_content_size(hwnd), (None, None));

        // SAFETY: the test's own window.
        let _ = unsafe { DestroyWindow(hwnd) };
    }

    #[test]
    fn hidden_menu_bar_does_not_inflate_held_placement() {
        use nsh_core::desktop::{DesktopCommand, MenuItem, OpenWindow};
        use windows::Win32::UI::WindowsAndMessaging::GetMenu;

        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        let area = work_area_of(app.hwnd())
            .and_then(|work| with_screens(|s| Some(s.0.first()?.bounds(work))))
            .unwrap_or_else(|| {
                Bounds::new(point(px(100.0), px(100.0)), size(px(1200.0), px(800.0)))
            });
        let saved = WindowPlacement::new(
            WindowMode::Normal,
            Bounds::new(
                point(px(area.origin.x.0 + 60.0), px(area.origin.y.0 + 60.0)),
                size(px(420.0), px(320.0)),
            ),
        );

        let id = 77;
        let view = crate::view::NshView::new(id, nsh_core::ViewKind::Modal);
        view.insert_before(&surface.root, None);
        let mut open = OpenWindow::default();
        open.placement = Some(saved);
        crate::app_window::command(
            &surface,
            id,
            Some(&view),
            &DesktopCommand::OpenWindow(Box::new(open)),
        );
        let hwnd = crate::app_window::hwnd_of(&surface, id).expect("app window opened");
        let held_before = window::held_placement(hwnd).expect("restored placement held");
        assert_eq!(held_before, saved);

        let mut outer_before = RECT::default();
        // SAFETY: queries the test window rect before attaching the menu bar.
        unsafe { GetWindowRect(hwnd, &mut outer_before).unwrap() };

        // Attaching the application menu bar while hidden triggers chrome::update_bar -> fit_content,
        // which must not bake the menu bar's frame height into held_placement.
        crate::chrome::command(
            &surface,
            &DesktopCommand::SetMenu(Some(
                vec![MenuItem::Submenu {
                    label: "File".into(),
                    enabled: true,
                    items: Vec::new(),
                    icon: None,
                    symbol: None,
                    inline: false,
                }]
                .into(),
            )),
        );
        let mut outer_after = RECT::default();
        // SAFETY: queries the menu bar and rect of this thread's test window.
        unsafe {
            assert!(!GetMenu(hwnd).is_invalid(), "menu bar must attach");
            GetWindowRect(hwnd, &mut outer_after).unwrap();
        }
        assert!(
            outer_after.bottom - outer_after.top > outer_before.bottom - outer_before.top,
            "SetMenu on hidden app window must run fit_content and grow outer height (before={outer_before:?}, after={outer_after:?})"
        );
        assert_eq!(
            window::held_placement(hwnd),
            Some(held_before),
            "menu bar frame compensation must not inflate held_placement"
        );

        window::show(hwnd);
        let shown = state(hwnd).unwrap();
        assert!(
            (shown.bounds.size.height.0 - saved.bounds.size.height.0).abs() < 1.0,
            "shown outer height {:?} must match restored outer height {:?} without menu bar drift",
            shown.bounds.size.height,
            saved.bounds.size.height
        );

        crate::app_window::close_all(&surface);
        // SAFETY: destroys the test host window owned by this thread.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn hidden_menu_bar_after_set_content_size_preserves_content_height_when_shown() {
        use nsh_core::desktop::{DesktopCommand, MenuItem, OpenWindow, WindowFrame, WindowRequest};
        use windows::Win32::UI::WindowsAndMessaging::GetMenu;

        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        let area = work_area_of(app.hwnd())
            .and_then(|work| with_screens(|s| Some(s.0.first()?.bounds(work))))
            .unwrap_or_else(|| {
                Bounds::new(point(px(100.0), px(100.0)), size(px(1200.0), px(800.0)))
            });
        let saved = WindowPlacement::new(
            WindowMode::Normal,
            Bounds::new(
                point(px(area.origin.x.0 + 60.0), px(area.origin.y.0 + 60.0)),
                size(px(420.0), px(320.0)),
            ),
        );

        let id = 78;
        let view = crate::view::NshView::new(id, nsh_core::ViewKind::Modal);
        view.insert_before(&surface.root, None);
        let mut open = OpenWindow::default();
        open.placement = Some(saved);
        crate::app_window::command(
            &surface,
            id,
            Some(&view),
            &DesktopCommand::OpenWindow(Box::new(open)),
        );
        let hwnd = crate::app_window::hwnd_of(&surface, id).expect("app window opened");

        // Request 500x200 content size, center while hidden, then attach menu bar before show.
        crate::shell::request(
            hwnd,
            &WindowRequest::SetContentSize {
                width: Some(px(500.0)),
                height: Some(px(200.0)),
            },
        );
        center(hwnd, None);
        assert_eq!(
            window::held_content_size(hwnd),
            (Some(px(500.0)), Some(px(200.0))),
            "center() on a hidden window must preserve held_content_size"
        );
        crate::chrome::command(
            &surface,
            &DesktopCommand::SetMenu(Some(
                vec![MenuItem::Submenu {
                    label: "File".into(),
                    enabled: true,
                    items: Vec::new(),
                    icon: None,
                    symbol: None,
                    inline: false,
                }]
                .into(),
            )),
        );
        // SAFETY: queries the menu bar of this thread's test window.
        assert!(
            unsafe { !GetMenu(hwnd).is_invalid() },
            "menu bar must attach"
        );

        window::show(hwnd);
        let shown = state(hwnd).unwrap();
        assert!(
            (shown.content_bounds.size.width.0 - 500.0).abs() < 1.0
                && (shown.content_bounds.size.height.0 - 200.0).abs() < 1.0,
            "late menu bar must not cut into requested 500x200 content size, got {:?}",
            shown.content_bounds.size
        );

        // A later set_bounds clears the axis it overrides while keeping the other held axis.
        crate::shell::request(hwnd, &WindowRequest::Hide);
        set_placement(hwnd, saved);
        crate::shell::request(
            hwnd,
            &WindowRequest::SetContentSize {
                width: Some(px(500.0)),
                height: Some(px(200.0)),
            },
        );
        set_bounds(
            hwnd,
            &WindowFrame {
                height: Some(px(360.0)),
                ..Default::default()
            },
        );
        assert_eq!(window::held_content_size(hwnd), (Some(px(500.0)), None));
        window::show(hwnd);
        let after_bounds = state(hwnd).unwrap();
        assert!(
            (after_bounds.content_bounds.size.width.0 - 500.0).abs() < 1.0
                && (after_bounds.bounds.size.height.0 - 360.0).abs() < 1.0,
            "set_bounds(height=360) must override held content height while preserving held width: bounds={:?}, content={:?}",
            after_bounds.bounds.size,
            after_bounds.content_bounds.size
        );

        // A later set_placement clears held content size completely.
        crate::shell::request(hwnd, &WindowRequest::Hide);
        set_placement(hwnd, saved);
        crate::shell::request(
            hwnd,
            &WindowRequest::SetContentSize {
                width: Some(px(500.0)),
                height: Some(px(200.0)),
            },
        );
        let explicit = WindowPlacement::new(
            WindowMode::Normal,
            Bounds::new(
                point(px(area.origin.x.0 + 80.0), px(area.origin.y.0 + 80.0)),
                size(px(440.0), px(340.0)),
            ),
        );
        set_placement(hwnd, explicit);
        assert_eq!(window::held_content_size(hwnd), (None, None));
        window::show(hwnd);
        let after_placement = state(hwnd).unwrap();
        assert!(
            (after_placement.bounds.size.width.0 - 440.0).abs() < 1.0
                && (after_placement.bounds.size.height.0 - 340.0).abs() < 1.0,
            "explicit set_placement must clear earlier held content size: got {:?}",
            after_placement.bounds.size
        );

        crate::app_window::close_all(&surface);
        // SAFETY: destroys the test host window owned by this thread.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn hidden_set_content_size_survives_held_mode_without_held_placement() {
        use nsh_core::desktop::WindowRequest;

        let app = crate::AppView::new(None, Default::default()).unwrap();
        let hwnd = app.hwnd();
        assert_eq!(window::held_placement(hwnd), None);

        // Hidden window without restoreBounds starts at 400x200, asks for Maximized,
        // then content grows to 300pt before show: restoring from Maximized must show 300pt.
        crate::shell::request(
            hwnd,
            &WindowRequest::SetContentSize {
                width: Some(px(400.0)),
                height: Some(px(200.0)),
            },
        );
        set_mode(hwnd, WindowMode::Maximized);
        crate::shell::request(
            hwnd,
            &WindowRequest::SetContentSize {
                width: None,
                height: Some(px(300.0)),
            },
        );
        window::show(hwnd);
        assert_eq!(state(hwnd).unwrap().mode, WindowMode::Maximized);
        set_mode(hwnd, WindowMode::Normal);
        let restored = state(hwnd).unwrap();
        assert_eq!(restored.mode, WindowMode::Normal);
        assert!(
            (restored.content_bounds.size.height.0 - 300.0).abs() < 1.0,
            "restoring maximized window without held_placement must keep 300pt content height, got {:?}",
            restored.content_bounds.size
        );

        // Asking for a size while held FullScreen also survives switching back to Normal before show.
        crate::shell::request(hwnd, &WindowRequest::Hide);
        assert_eq!(window::held_placement(hwnd), None);
        set_mode(hwnd, WindowMode::FullScreen);
        crate::shell::request(
            hwnd,
            &WindowRequest::SetContentSize {
                width: None,
                height: Some(px(260.0)),
            },
        );
        set_mode(hwnd, WindowMode::Normal);
        window::show(hwnd);
        let shown = state(hwnd).unwrap();
        assert_eq!(shown.mode, WindowMode::Normal);
        assert!(
            (shown.content_bounds.size.height.0 - 260.0).abs() < 1.0,
            "returning from held FullScreen to Normal before show must keep 260pt content height, got {:?}",
            shown.content_bounds.size
        );

        // SAFETY: the test's own window.
        let _ = unsafe { DestroyWindow(hwnd) };
    }
}
