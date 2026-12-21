//! The platform's part of `nsh test --target windows`
//! (`nsh_testing::agent`): where a node's view is in the window, and the
//! input a user's hands give there, through the handlers the window's
//! messages go through ([`crate::synth`]). The agent calls from a thread
//! of its own; each call does its work on the surface's UI thread
//! ([`crate::window::UiThread::invoke`]) and returns once it is done.

use std::{
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use nsh_core::{
    NodeId, ROOT_ID,
    geometry::{Bounds, Point, Points, Size, point},
};
use nsh_testing::agent::{Key, Native};

use crate::{
    input::{Modifiers, PointerKind, WheelEvent},
    surface::Surface,
    synth,
    window::UiThread,
};

/// How long a call waits for the main thread at most.
const MAIN: Duration = Duration::from_secs(10);
/// A press's hold, as a quick click's.
const CLICK: Duration = Duration::from_millis(60);
/// A display frame, when the compositor cannot say when the next one is.
const FRAME: Duration = Duration::from_millis(16);
/// How far one wheel event moves at most, in points.
const SCROLL_STEP: f32 = 20.0;
/// Waits for the compositor's next frame, as input devices report once
/// per refresh: a fixed sleep (Win32 timers tick every ~15.6 ms) sent
/// fewer events than the display shows frames, so scrolled pages drew at
/// a fraction of its rate.
fn next_frame() {
    // SAFETY: a plain call; it fails while composition is off (a locked or
    // remote session).
    if unsafe { windows::Win32::Graphics::Dwm::DwmFlush() }.is_err() {
        std::thread::sleep(FRAME);
    }
}

/// The virtual keys the agent presses.
const VK_BACK: u16 = 0x08;
const VK_RETURN: u16 = 0x0D;
const VK_ESCAPE: u16 = 0x1B;
const VK_A: u16 = 0x41;

/// The surface the agent acts on, by key (its calls must be `Send`).
pub(crate) struct WindowsNative {
    key: u64,
    /// The window the pointer acts in (its root node; `ROOT_ID`: the main
    /// window), [`Native::target_window`]'s.
    target: Arc<AtomicU64>,
    /// The UI thread the surface lives on.
    ui: UiThread,
    /// Whether the last call that got nothing back waited [`MAIN`] in vain
    /// (the window's thread busy) rather than finding the surface gone.
    /// One flag for every call: an agent's steps run one at a time on its
    /// worker thread (`nsh_testing`'s `Worker`), so the error a call builds
    /// reads its own wait.
    late: AtomicBool,
    /// Whether a call waited [`MAIN`] in vain since the agent last asked
    /// ([`Native::take_unanswered`]): calls that return no error (a view's
    /// bounds, the viewport) are not the app's state then.
    missed: AtomicBool,
    /// The last primary press, which the next one may follow.
    last_click: Mutex<Option<Click>>,
}

/// A primary press: where and when, and its place in a run of clicks.
#[derive(Clone, Copy)]
struct Click {
    x: f32,
    y: f32,
    time: Instant,
    count: u32,
}

/// The error of a call the window's thread did not answer in [`MAIN`].
fn unanswered() -> String {
    format!("the window did not answer in {} s", MAIN.as_secs())
}

impl WindowsNative {
    pub(crate) fn new(key: u64, ui: UiThread) -> Self {
        WindowsNative {
            key,
            target: Arc::new(AtomicU64::new(ROOT_ID as u64)),
            ui,
            late: AtomicBool::new(false),
            missed: AtomicBool::new(false),
            last_click: Mutex::new(None),
        }
    }

    /// The click count of a primary press at `(x, y)` now, as the window
    /// counts real presses (`window::count_clicks`): one near the last
    /// within the system's double-click time and rectangle is its next
    /// click, so presses in a row double and triple click.
    fn click_count(&self, x: f32, y: f32) -> u32 {
        use windows::Win32::UI::{
            Input::KeyboardAndMouse::GetDoubleClickTime,
            WindowsAndMessaging::{GetSystemMetrics, SM_CXDOUBLECLK, SM_CYDOUBLECLK},
        };
        // SAFETY: plain system queries.
        let (max_ms, max_x, max_y) = unsafe {
            (
                GetDoubleClickTime(),
                GetSystemMetrics(SM_CXDOUBLECLK),
                GetSystemMetrics(SM_CYDOUBLECLK),
            )
        };
        let now = Instant::now();
        let mut last = self.last_click.lock().unwrap_or_else(|e| e.into_inner());
        let count = match *last {
            Some(last)
                if now.duration_since(last.time) <= Duration::from_millis(max_ms.into())
                    && (x - last.x).abs() <= max_x as f32 / 2.0
                    && (y - last.y).abs() <= max_y as f32 / 2.0 =>
            {
                last.count + 1
            }
            _ => 1,
        };
        *last = Some(Click {
            x,
            y,
            time: now,
            count,
        });
        count
    }

    /// A press that starts no click (another button, a drag): the next
    /// primary press is a first click.
    fn forget_click(&self) {
        *self.last_click.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Why the last call got nothing back, for its error.
    fn gone(&self) -> String {
        if self.late.load(Ordering::Relaxed) {
            unanswered()
        } else {
            "the window is gone".to_owned()
        }
    }

    /// `f` on the main thread with the surface's input in the window the
    /// pointer acts in ([`Native::target_window`]): its points are that
    /// window's content's.
    fn in_target<R: Send + 'static>(
        &self,
        f: impl FnOnce(&Rc<Surface>) -> R + Send + 'static,
    ) -> Option<R> {
        let target = self.target.clone();
        self.on_main(move |s| {
            let id = target.load(Ordering::Relaxed) as NodeId;
            let _root = (id != ROOT_ID)
                .then(|| crate::app_window::enter(s, id))
                .flatten();
            f(s)
        })
    }

    /// `f` on the main thread with the surface's input in the window that
    /// has the keyboard focus, as the keyboard's keys go there.
    fn in_focused<R: Send + 'static>(
        &self,
        f: impl FnOnce(&Rc<Surface>) -> R + Send + 'static,
    ) -> Option<R> {
        self.on_main(move |s| {
            let _root = focused_window_id(s).and_then(|id| crate::app_window::enter(s, id));
            f(s)
        })
    }

    /// `f` with the surface on its UI thread, waited for; `None` once
    /// the surface is gone.
    fn on_main<R: Send + 'static>(
        &self,
        f: impl FnOnce(&Rc<Surface>) -> R + Send + 'static,
    ) -> Option<R> {
        let (tx, rx) = mpsc::channel();
        let key = self.key;
        self.ui.invoke(move || {
            let _ = tx.send(Surface::by_key(key).map(|surface| f(&surface)));
        });
        let got = rx.recv_timeout(MAIN);
        let late = matches!(got, Err(mpsc::RecvTimeoutError::Timeout));
        self.late.store(late, Ordering::Relaxed);
        if late {
            self.missed.store(true, Ordering::Relaxed);
        }
        got.ok().flatten()
    }

    fn click(&self, at: Point<Points>, hold: Duration, button: u8) {
        let (x, y) = (at.x.0, at.y.0);
        let target = self.target.load(Ordering::Relaxed) as NodeId;
        // Quick primary presses in a row are a double or triple click; a
        // held one (a long press) or another button starts none.
        let clicks = if button == 0 && hold <= CLICK {
            self.click_count(x, y)
        } else {
            self.forget_click();
            1
        };
        self.in_target(move |s| {
            // A press in a window activates it, as a click does. In the same
            // turn of the UI thread as the press: what the app shows for the
            // focus it gets (a batch applied between the two) must not move
            // the view from under the point found before.
            activate(s, target);
            // A real pointer arrives before it presses (hover state).
            synth::pointer(s, PointerKind::Move, x, y, 0, 0);
            synth::pointer_clicks(s, PointerKind::Down, x, y, button, 1 << button, clicks);
        });
        std::thread::sleep(hold);
        self.in_target(move |s| synth::pointer(s, PointerKind::Up, x, y, button, 0));
    }
}

impl Native for WindowsNative {
    fn bounds(&self, id: NodeId) -> Option<Bounds<Points>> {
        self.on_main(move |surface| {
            let view = surface.mounter.borrow().views.get(id)?;
            let to_root = view.to_root()?;
            let size = view.state().frame.size;
            mapped_bounds(
                |x, y| to_root.map(x, y),
                (0.0, 0.0, size.width.0, size.height.0),
            )
        })
        .flatten()
    }

    fn text_bounds(&self, text: NodeId, start: u32, end: u32) -> Option<Bounds<Points>> {
        self.on_main(move |surface| {
            let view = surface.mounter.borrow().views.get(text)?;
            let rect = crate::text::range_rect(&view.state(), start, end)?;
            let to_root = view.to_root()?;
            mapped_bounds(|x, y| to_root.map(x, y), rect)
        })
        .flatten()
    }

    fn viewport(&self) -> Size<Points> {
        let (width, height) = self.on_main(|s| s.size()).unwrap_or((0.0, 0.0));
        Size::new(Points(width), Points(height))
    }

    fn press(&self, at: Point<Points>) {
        self.click(at, CLICK, 0);
    }

    fn long_press(&self, at: Point<Points>, hold: Duration) {
        self.click(at, hold, 0);
    }

    fn scroll(&self, at: Point<Points>, delta: Point<Points>) {
        let (x, y) = (at.x.0, at.y.0);
        let (dx, dy) = (delta.x.0, delta.y.0);
        // A precision touchpad's events, one per display refresh, adding up
        // to it.
        let n = (dx.abs().max(dy.abs()) / SCROLL_STEP).ceil().max(1.0) as u32;
        for _ in 0..n {
            self.in_target(move |s| {
                crate::input::wheel(
                    s,
                    WheelEvent {
                        x,
                        y,
                        dx: dx / n as f32,
                        dy: dy / n as f32,
                        precise: true,
                        modifiers: synth::held_keys(),
                        time: s.clock(),
                    },
                );
            });
            next_frame();
        }
    }

    fn drag(
        &self,
        from: Point<Points>,
        to: Point<Points>,
        options: nsh_testing::DragOptions,
    ) -> Result<(), String> {
        nsh_testing::agent::refuse_custom_drag("drag", options)?;
        self.forget_click();
        let (x, y) = (from.x.0, from.y.0);
        self.in_target(move |s| {
            synth::pointer(s, PointerKind::Move, x, y, 0, 0);
            synth::pointer(s, PointerKind::Down, x, y, 0, 1);
        });
        std::thread::sleep(nsh_testing::agent::LANDING);
        let mut last = from;
        for at in nsh_testing::agent::drag_path(from, to) {
            next_frame();
            let (x, y) = (at.x.0, at.y.0);
            // The primary button is held: a drag.
            self.in_target(move |s| synth::pointer(s, PointerKind::Move, x, y, 0, 1));
            last = at;
        }
        let (x, y) = (last.x.0, last.y.0);
        self.in_target(move |s| synth::pointer(s, PointerKind::Up, x, y, 0, 0));
        Ok(())
    }

    fn drag_and_hold(
        &self,
        from: Point<Points>,
        to: Point<Points>,
        options: nsh_testing::DragOptions,
    ) -> Result<(), String> {
        nsh_testing::agent::refuse_custom_drag("dragAndHold", options)?;
        self.forget_click();
        let (x, y) = (from.x.0, from.y.0);
        self.in_target(move |s| {
            synth::pointer(s, PointerKind::Move, x, y, 0, 0);
            synth::pointer(s, PointerKind::Down, x, y, 0, 1);
        })
        .ok_or_else(|| self.gone())?;
        std::thread::sleep(nsh_testing::agent::LANDING);
        for at in nsh_testing::agent::drag_path(from, to) {
            next_frame();
            let (x, y) = (at.x.0, at.y.0);
            self.in_target(move |s| synth::pointer(s, PointerKind::Move, x, y, 0, 1));
        }
        Ok(())
    }

    fn drop_at(&self, at: Point<Points>) -> Result<(), String> {
        let (x, y) = (at.x.0, at.y.0);
        self.in_target(move |s| synth::pointer(s, PointerKind::Up, x, y, 0, 0))
            .ok_or_else(|| self.gone())
    }

    fn drop_files(&self, at: Point<Points>, uris: Vec<String>) -> Result<(), String> {
        let (x, y) = (at.x.0, at.y.0);
        self.in_target(move |s| crate::file_drop::drop_uris(s, x, y, uris))
            .unwrap_or_else(|| Err(self.gone()))
    }

    fn hold_keys(&self, keys: &str, down: bool) -> Result<(), String> {
        let mut m = Modifiers::default();
        for name in keys.split('+') {
            match name.trim().to_ascii_lowercase().as_str() {
                // Windows' command key is Control.
                "mod" | "ctrl" | "control" => m.ctrl = true,
                "alt" | "option" => m.alt = true,
                "shift" => m.shift = true,
                "meta" | "cmd" | "command" | "super" | "win" => m.meta = true,
                other => {
                    return Err(format!(
                        "`{other}` is no modifier key: mod, shift, alt, ctrl or meta"
                    ));
                }
            }
        }
        self.on_main(move |_| synth::hold(m, down))
            .ok_or_else(|| self.gone())
    }

    fn type_text(&self, text: &str) {
        // Key by key, as a keyboard's characters come.
        for ch in text.chars() {
            self.in_focused(move |s| synth::type_text(s, &ch.to_string()));
        }
    }

    fn key(&self, key: Key) {
        let (vk, modifiers) = match key {
            Key::Return => (VK_RETURN, Modifiers::default()),
            Key::Backspace => (VK_BACK, Modifiers::default()),
            Key::SelectAll => (
                VK_A,
                Modifiers {
                    ctrl: true,
                    ..Modifiers::default()
                },
            ),
        };
        self.in_focused(move |s| synth::press(s, vk, modifiers));
    }

    fn focused(&self) -> Option<NodeId> {
        self.in_focused(|s| {
            crate::text_input::focused_in(s, s.input_root().id()).map(|view| view.id())
        })
        .flatten()
    }

    fn paste(&self, content: &nsh_core::PasteEvent) -> Result<(), String> {
        // As the user's paste of `content` does, without the system's
        // clipboard: reported, then its text inserted as `pasteBehavior`
        // says.
        let content = content.clone();
        self.in_focused(move |s| crate::text_input::paste_focused(s, content))
            .unwrap_or_else(|| Err(self.gone()))
    }

    fn compose(&self, text: &str) -> Result<(), String> {
        let text = text.to_owned();
        self.in_focused(move |s| crate::text_input::compose_focused(s, &text))
            .unwrap_or_else(|| Err(self.gone()))
    }

    fn mouse(&self) -> bool {
        true
    }

    fn right_click(&self, at: Point<Points>) -> Result<(), String> {
        // The secondary button.
        self.click(at, CLICK, 1);
        Ok(())
    }

    fn press_button(&self, at: Point<Points>, button: nsh_core::MouseButton) -> Result<(), String> {
        self.click(at, CLICK, mouse_button_index(button));
        Ok(())
    }

    fn choose_menu_item(&self, path: &[String]) -> Result<(), String> {
        let path = path.to_vec();
        self.on_main(move |s| crate::chrome::choose_open_menu(s, &path))
            .unwrap_or_else(|| Err(self.gone()))
    }

    fn close_menu(&self) -> Result<(), String> {
        self.on_main(|s| crate::chrome::close_open_menu(s))
            .unwrap_or_else(|| Err(self.gone()))
    }

    fn hover(&self, at: Point<Points>) -> Result<(), String> {
        let (x, y) = (at.x.0, at.y.0);
        self.in_target(move |s| synth::pointer(s, PointerKind::Move, x, y, 0, 0))
            .ok_or_else(|| self.gone())
    }

    fn wheel(&self, at: Point<Points>, delta: Point<Points>) -> Result<(), String> {
        let (x, y) = (at.x.0, at.y.0);
        let (dx, dy) = (delta.x.0, delta.y.0);
        self.in_target(move |s| {
            crate::input::wheel(
                s,
                WheelEvent {
                    x,
                    y,
                    dx,
                    dy,
                    precise: true,
                    modifiers: synth::held_keys(),
                    time: s.clock(),
                },
            );
        })
        .ok_or_else(|| self.gone())
    }

    fn press_keys(&self, keys: &str) -> Result<(), String> {
        let stroke = nsh_core::keymap::Keystroke::parse(keys, nsh_core::platform::Os::Windows)
            .map_err(|e| e.to_string())?;
        let vk = stroke
            .key
            .virtual_key()
            .ok_or_else(|| format!("{keys:?} has no key on a Windows keyboard"))?;
        let m = stroke.modifiers;
        let modifiers = Modifiers {
            shift: m.shift,
            ctrl: m.ctrl,
            alt: m.alt,
            meta: m.cmd,
        };
        self.in_focused(move |s| synth::press(s, vk, modifiers))
            .ok_or_else(|| self.gone())
    }

    fn input_text(&self, id: NodeId) -> Option<String> {
        self.on_main(move |surface| {
            let view = surface.mounter.borrow().views.get(id)?;
            crate::text_input::current_text(&view)
        })
        .flatten()
    }

    fn back(&self) -> Result<(), String> {
        // Escape, as a user goes back (as on macOS and Linux): what the
        // app shows over the page (a popover, a toast) hears it before
        // the navigation does. In a focused field it only leaves it, so
        // then once more.
        self.in_focused(|s| {
            if crate::text_input::focused_in(s, s.input_root().id()).is_some() {
                synth::press(s, VK_ESCAPE, Modifiers::default());
            }
            synth::press(s, VK_ESCAPE, Modifiers::default());
        })
        .ok_or_else(|| self.gone())
    }

    fn answer_dialog(&self, button: Option<&str>) -> Result<(), String> {
        let button = button.map(str::to_owned);
        let (x, y) = self
            .on_main(move |s| crate::system::dialog_point(s, button.as_deref()))
            .unwrap_or_else(|| Err(self.gone()))?;
        self.click(point(Points(x), Points(y)), CLICK, 0);
        Ok(())
    }

    fn animating(&self) -> bool {
        self.on_main(|s| s.animating()).unwrap_or(false)
    }

    fn screenshot(&self) -> Result<Vec<u8>, String> {
        let target = self.target.load(Ordering::Relaxed) as NodeId;
        self.on_main(move |s| synth::screenshot(s, target))
            .unwrap_or_else(|| Err(self.gone()))
    }

    fn window_screenshot(&self, window: NodeId) -> Result<Vec<u8>, String> {
        self.on_main(move |s| synth::window_screenshot(s, window))
            .unwrap_or_else(|| Err(self.gone()))
    }

    fn resize(&self, width: Points, height: Points) -> Result<(), String> {
        let target = self.target.load(Ordering::Relaxed) as NodeId;
        self.on_main(move |s| synth::resize(s, target, width.0, height.0))
            .ok_or_else(|| self.gone())
    }

    fn set_dark(&self, dark: bool) -> Result<(), String> {
        self.on_main(move |s| {
            crate::system::simulate_system_scheme(dark);
            crate::system::settings_changed(s);
        })
        .ok_or_else(|| self.gone())
    }

    fn target_window(&self, window: NodeId) -> Result<(), String> {
        let known = self
            .on_main(move |s| window == ROOT_ID || crate::app_window::is_window(s, window))
            .ok_or_else(|| self.gone())?;
        if !known {
            return Err(format!("no window shows node {window}"));
        }
        self.target.store(window as u64, Ordering::Relaxed);
        Ok(())
    }

    fn window_state(
        &self,
        window: NodeId,
    ) -> Result<Option<nsh_core::desktop::WindowState>, String> {
        self.on_main(move |s| {
            if window == ROOT_ID {
                crate::window_state::state(s.hwnd())
            } else {
                crate::app_window::state(s, window)
            }
        })
        .ok_or_else(|| self.gone())
    }

    fn press_window_close(&self, window: NodeId) -> Result<(), String> {
        self.on_main(move |s| {
            let hwnd = if window == ROOT_ID {
                Some(s.hwnd())
            } else {
                crate::app_window::hwnd_of(s, window)
            };
            let hwnd = hwnd.ok_or_else(|| format!("no window shows node {window}"))?;
            crate::chrome::press_close_button(hwnd)
        })
        .unwrap_or_else(|| Err(self.gone()))
    }

    fn take_unanswered(&self) -> Option<String> {
        self.missed.swap(false, Ordering::Relaxed).then(unanswered)
    }

    fn quit(&self) {
        self.on_main(|s| {
            // SAFETY: a plain call on the surface's window.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(s.hwnd()) };
        });
    }
}

/// The app window whose root `agent::in_focused` enters (`None` for the
/// surface's own root): the foreground window when it belongs to `surface`,
/// else — when another app has the foreground (e.g. `nsh test --attach`) or a
/// background host has no key window — the focused field's window (keeping a
/// root field on `ROOT_ID`) or a visible focusable app window.
fn focused_window_id(surface: &Rc<Surface>) -> Option<NodeId> {
    let active = crate::window::foreground();
    if crate::window::surface_of(active).is_some_and(|w| Rc::ptr_eq(&w, surface)) {
        return crate::window::app_window_root(active);
    }
    if let Some(view) = crate::text_input::focused(surface) {
        let id = crate::app_window::window_of(surface, &view);
        return (id != ROOT_ID).then_some(id);
    }
    crate::app_window::activation_target(surface, surface.hwnd())
        .and_then(crate::window::app_window_root)
}

/// Activates the window whose root node is `window`, as pressing in it does
/// (in a background app: it gets the keyboard, nothing comes to the
/// foreground).
fn activate(surface: &Surface, window: NodeId) {
    let hwnd = if window == ROOT_ID {
        surface.hwnd()
    } else {
        match crate::app_window::hwnd_of(surface, window) {
            Some(hwnd) => hwnd,
            None => return,
        }
    };
    if !crate::window_state::top_level(hwnd)
        || crate::window::shell(hwnd).is_some_and(|s| !s.attrs().focusable)
    {
        return;
    }
    crate::window::set_foreground(hwnd);
}

/// Maps a `MouseButton` to the Windows pointer button index used by
/// [`crate::synth`] and [`crate::input`].
fn mouse_button_index(button: nsh_core::MouseButton) -> u8 {
    match button {
        nsh_core::MouseButton::Left => 0,
        nsh_core::MouseButton::Right => 1,
        nsh_core::MouseButton::Middle => 2,
        nsh_core::MouseButton::Back => 3,
        nsh_core::MouseButton::Forward => 4,
    }
}

/// The box `(x, y, width, height)` of a view (in its coordinates) in the
/// root's, through `map`, the view's transform to the root: the box
/// around its mapped corners.
fn mapped_bounds(
    map: impl Fn(f32, f32) -> Option<(f32, f32)>,
    (x, y, width, height): (f32, f32, f32, f32),
) -> Option<Bounds<Points>> {
    let corners = [
        (x, y),
        (x + width, y),
        (x, y + height),
        (x + width, y + height),
    ];
    let mapped: Vec<(f32, f32)> = corners
        .iter()
        .map(|&(x, y)| map(x, y))
        .collect::<Option<_>>()?;
    let (x0, y0) = mapped
        .iter()
        .fold((f32::MAX, f32::MAX), |(a, b), &(x, y)| (a.min(x), b.min(y)));
    let (x1, y1) = mapped
        .iter()
        .fold((f32::MIN, f32::MIN), |(a, b), &(x, y)| (a.max(x), b.max(y)));
    Some(Bounds::new(
        point(Points(x0), Points(y0)),
        Size::new(Points(x1 - x0), Points(y1 - y0)),
    ))
}

#[cfg(test)]
mod tests {
    use nsh_core::{
        Command, InputConfig, MountItem, ROOT_ID, ViewKind,
        desktop::{DesktopCommand, OpenWindow, WindowOptions},
    };
    use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

    use super::{focused_window_id, mouse_button_index};

    #[test]
    fn mouse_button_index_matches_windows_pointer_indices() {
        use nsh_core::MouseButton;
        assert_eq!(mouse_button_index(MouseButton::Left), 0);
        assert_eq!(mouse_button_index(MouseButton::Right), 1);
        assert_eq!(mouse_button_index(MouseButton::Middle), 2);
        assert_eq!(mouse_button_index(MouseButton::Back), 3);
        assert_eq!(mouse_button_index(MouseButton::Forward), 4);
    }

    #[test]
    fn focused_window_id_respects_surfaces_foreground_and_falls_back_when_unfocused() {
        std::thread::spawn(|| {
            crate::window::run_in_background();
            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();

            let open_window = |id: u32| {
                let mut opts = OpenWindow::default();
                opts.options = WindowOptions::new(format!("win-{id}"));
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
                        command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(Box::new(
                            opts,
                        )))),
                    },
                ] {
                    m.apply(surface, &item);
                }
                m.end_batch(surface);
            };

            open_window(7);
            open_window(8);
            {
                let mut m = surface.mounter.borrow_mut();
                for item in [
                    MountItem::Create {
                        id: 9,
                        kind: ViewKind::Input,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 9,
                        before: None,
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
                    MountItem::Create {
                        id: 11,
                        kind: ViewKind::Input,
                    },
                    MountItem::Insert {
                        parent: 8,
                        child: 11,
                        before: None,
                    },
                ] {
                    m.apply(surface, &item);
                }
                m.end_batch(surface);
            }

            // Hidden app windows and no focused field -> no app window is entered.
            assert_eq!(focused_window_id(surface), None);

            // Once window 7 is visible, fallback picks it when no field is focused.
            let hwnd_a = crate::app_window::hwnd_of(surface, 7).unwrap();
            // SAFETY: show window 7 without activating so activation_target sees it.
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                    hwnd_a,
                    windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE,
                );
            }
            assert_eq!(focused_window_id(surface), Some(7));

            // A focused field on the surface's own root stays on ROOT_ID (`None`) even while
            // a visible app window is open.
            let root_input = surface.view(9).unwrap();
            let input_a = surface.view(10).unwrap();
            let input_b = surface.view(11).unwrap();
            crate::text_input::config(surface, &root_input, &InputConfig::default());
            crate::text_input::config(surface, &input_a, &InputConfig::default());
            crate::text_input::config(surface, &input_b, &InputConfig::default());
            crate::text_input::focus(&root_input);
            assert_eq!(focused_window_id(surface), None);

            // Focus an input in window 8 while no window of this surface is foreground -> follows
            // the focused field's window (e.g. `nsh test --attach` with another app active).
            crate::text_input::focus(&input_b);
            assert_eq!(focused_window_id(surface), Some(8));

            // When one of this surface's own windows IS foreground (window 7), stay in window 7
            // instead of falling back to window 8's focused field.
            crate::window::set_foreground(hwnd_a);
            assert_eq!(focused_window_id(surface), Some(7));

            crate::text_input::stopped(surface);
            crate::app_window::close_all(surface);
            // SAFETY: destroying the test app host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        })
        .join()
        .unwrap();
    }
}
