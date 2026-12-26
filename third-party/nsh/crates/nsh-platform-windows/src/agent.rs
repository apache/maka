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
/// How long a screenshot waits for the images it shows at most.
const IMAGES: Duration = Duration::from_secs(5);
/// How often a screenshot looks again at images still loading.
const IMAGE_POLL: Duration = Duration::from_millis(20);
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
    /// Moved forward by each automatic settle since the press.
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

    /// A picture of the window `window` names (`None`: the targeted / active
    /// window, [`synth::user_window`]), once the images it shows have loaded:
    /// while one is still loading ([`crate::image::loading`]: read, decoded,
    /// handed to its view, faded in), checked again after flushing pending
    /// paint, the picture waits, [`IMAGES`] at most; then it is taken as it
    /// is, the images it lacks logged. The UI thread goes on meanwhile.
    fn shot(&self, window: Option<NodeId>) -> Result<Vec<u8>, String> {
        enum Shot {
            Loading,
            Flushed,
            Taken(Result<Vec<u8>, String>),
        }
        let target = self.target.load(Ordering::Relaxed) as NodeId;
        let deadline = Instant::now() + IMAGES;
        let mut flushed = false;
        loop {
            let last = Instant::now() >= deadline;
            let result = self
                .on_main(move |s| -> Result<Shot, String> {
                    let (hwnd, root) = shot_target(s, window, target)?;
                    let loading = crate::image::loading(&root);
                    if !loading.is_empty() && !last {
                        return Ok(Shot::Loading);
                    }
                    if !flushed {
                        // Flush any pending paint (for example from a freshly
                        // loaded image) before capturing so PrintWindow sees
                        // the updated swap chain and any draw-time reload has
                        // a chance to start before the final check.
                        // SAFETY: plain call on this thread's live window.
                        let _ = unsafe { windows::Win32::Graphics::Gdi::UpdateWindow(hwnd) };
                        return Ok(Shot::Flushed);
                    }
                    if !loading.is_empty() {
                        log::warn!(
                            "screenshot taken without the images still loading after {} s: {}",
                            IMAGES.as_secs(),
                            loading.join(", ")
                        );
                    }
                    let png = match window {
                        Some(id) => synth::window_screenshot(s, id),
                        None => synth::screenshot(s, target),
                    };
                    Ok(Shot::Taken(png))
                })
                .unwrap_or_else(|| Err(self.gone()))?;
            match result {
                Shot::Loading => {
                    flushed = false;
                    std::thread::sleep(IMAGE_POLL);
                }
                Shot::Flushed => {
                    flushed = true;
                    next_frame();
                }
                Shot::Taken(png) => return png,
            }
        }
    }
}

impl Native for WindowsNative {
    fn bounds(&self, id: NodeId) -> Option<Bounds<Points>> {
        self.on_main(move |surface| {
            let view = surface.mounter.borrow().views.get(id)?;
            if view.is_hidden() {
                return None;
            }
            let to_root = view.to_root()?;
            let size = view.state().frame.size;
            mapped_bounds(
                |x, y| to_root.map(x, y),
                (0.0, 0.0, size.width.0, size.height.0),
            )
        })
        .flatten()
    }

    fn layout_bounds(&self, id: NodeId) -> Option<Bounds<Points>> {
        self.on_main(move |surface| {
            let view = surface.mounter.borrow().views.get(id)?;
            if view.is_hidden() {
                return None;
            }
            let to_root = view.to_root_layout()?;
            let size = view.state().frame.size;
            mapped_bounds(
                |x, y| to_root.map(x, y),
                (0.0, 0.0, size.width.0, size.height.0),
            )
        })
        .flatten()
    }

    fn scroll_room(&self, id: NodeId, horizontal: bool) -> Option<(Points, Points)> {
        self.on_main(move |surface| {
            let view = surface.mounter.borrow().views.get(id)?;
            let state = view.state();
            let s = state.scroll.as_ref()?;
            Some(scroll_room_in(s, state.frame.size, horizontal))
        })
        .flatten()
    }

    fn text_bounds(&self, text: NodeId, start: u32, end: u32) -> Option<Bounds<Points>> {
        self.on_main(move |surface| {
            let view = surface.mounter.borrow().views.get(text)?;
            if view.is_hidden() {
                return None;
            }
            let rect = crate::text::range_rect(&view.state(), start, end)?;
            let to_root = view.to_root()?;
            mapped_bounds(|x, y| to_root.map(x, y), rect)
        })
        .flatten()
    }

    fn viewport(&self) -> Size<Points> {
        let target = self.target.load(Ordering::Relaxed) as NodeId;
        let (width, height) = self
            .on_main(move |s| synth::viewport(s, target))
            .unwrap_or((0.0, 0.0));
        Size::new(Points(width), Points(height))
    }

    fn did_settle(&self, elapsed: Duration) {
        let mut last = self.last_click.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(last) = last.as_mut() {
            last.time += elapsed;
        }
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

    fn system_menu_open(&self) -> bool {
        // An input's edit menu (`Command::OpenEditMenu`): a Win32 menu the
        // app's model does not hold.
        self.on_main(|s| crate::chrome::edit_menu_open(s))
            .unwrap_or(false)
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
        // the navigation does. In a focused field outside the newest
        // modal of a window without `closeOnEscape`, the first Escape
        // only leaves the field, so send a second one if—and only if—
        // the first actually ended editing (not when IME composition or
        // a key binding consumed Escape and kept focus).
        self.in_focused(|s| {
            let window = s.input_root().id();
            let blur_only = crate::text_input::focused_in(s, window).is_some_and(|field| {
                !crate::app_window::closes_on_escape(s, window)
                    && !crate::navigation::focus_in_modal(s, &field)
            });
            synth::press(s, VK_ESCAPE, Modifiers::default());
            if blur_only && crate::text_input::focused_in(s, window).is_none() {
                synth::press(s, VK_ESCAPE, Modifiers::default());
            }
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

    fn opening(&self) -> bool {
        self.on_main(|s| crate::app_window::opening(s))
            .unwrap_or(false)
    }

    fn screenshot(&self) -> Result<Vec<u8>, String> {
        self.shot(None)
    }

    fn window_screenshot(&self, window: NodeId) -> Result<Vec<u8>, String> {
        self.shot(Some(window))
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

/// Resolves the window handle and root view for a screenshot of `window`
/// (`None`: the active/targeted window via [`synth::user_window`]).
fn shot_target(
    surface: &Rc<Surface>,
    window: Option<NodeId>,
    target: NodeId,
) -> Result<(windows::Win32::Foundation::HWND, crate::view::NshView), String> {
    let id = match window {
        Some(ROOT_ID) => synth::user_window(surface, ROOT_ID),
        Some(id) => Some(id),
        None => synth::user_window(surface, target),
    };
    match id {
        Some(id) => {
            let (Some(hwnd), Some(root)) = (
                crate::app_window::hwnd_of(surface, id),
                crate::app_window::root_view(surface, id),
            ) else {
                return Err(format!("no window \"{id}\" is open"));
            };
            Ok((hwnd, root))
        }
        None => Ok((surface.hwnd(), surface.root.clone())),
    }
}

/// How far scroll state `s` in a viewport of `viewport` points can still
/// scroll along `horizontal`: `(back, on)` towards its start and end. A
/// disabled scroll view has no room.
fn scroll_room_in(
    s: &nsh_core::scroll::ScrollState,
    viewport: Size<Points>,
    horizontal: bool,
) -> (Points, Points) {
    if !s.behavior.enabled {
        return (Points::ZERO, Points::ZERO);
    }
    let max = s.max(viewport);
    let top = if !s.horizontal && s.live.refreshing {
        -s.behavior.refresh_inset().0
    } else {
        0.0
    };
    let ((min_x, min_y), (max_x, max_y)) = if s.zooms() {
        ((0.0, top), (max.x.0, max.y.0))
    } else if s.horizontal {
        ((0.0, 0.0), (max.x.0, 0.0))
    } else {
        ((0.0, top), (0.0, max.y.0))
    };
    let (p, min, max) = if horizontal {
        (s.x.0, min_x, max_x)
    } else {
        (s.y.0, min_y, max_y)
    };
    let (back, on) = ((p - min).max(0.0), (max - p).max(0.0));
    // A mirrored view's offset counts from its right.
    if horizontal && s.mirrored {
        (Points(on), Points(back))
    } else {
        (Points(back), Points(on))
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
    use std::{
        io::{Read, Write},
        sync::Arc,
        time::{Duration, Instant},
    };

    use nsh_core::{
        AttributedText, Command, EditAction, EventKind, EventPayload, ImageOptions, ImageSource,
        InputConfig, ModalAnimation, ModalConfig, MountItem, PayloadValue, Points, ROOT_ID,
        ResizeMode, ResolvedTextStyle, ScrollBehavior, Size, TextEngine, Transform, TransformKind,
        ViewKind, ViewStyle,
        desktop::{
            DesktopCommand, OpenWindow, WindowAttributes, WindowCloseCause, WindowEvent,
            WindowOptions, WindowRequest,
        },
        keymap::{KeyBinding, Keymap, Keystroke, When},
        platform::Os,
        scroll::ScrollState,
    };
    use nsh_testing::agent::Native;
    use windows::Win32::UI::WindowsAndMessaging::{
        DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, SW_SHOWNOACTIVATE,
        ShowWindow, TranslateMessage,
    };

    use super::{WindowsNative, focused_window_id, mouse_button_index, scroll_room_in};
    use crate::window::UiThread;

    /// Runs `f` on a worker thread while pumping Win32 messages on the UI
    /// thread so `WindowsNative::on_main` invocations execute promptly.
    fn on_worker<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let handle = std::thread::spawn(f);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !handle.is_finished() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for agent call"
            );
            let mut msg = MSG::default();
            // SAFETY: pumps messages queued for this test UI thread.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        handle.join().expect("worker thread panicked")
    }

    fn apply(surface: &std::rc::Rc<crate::surface::Surface>, items: &[MountItem]) {
        let mut m = surface.mounter.borrow_mut();
        for item in items {
            m.apply(surface, item);
        }
        m.end_batch(surface);
    }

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

    #[test]
    fn viewport_returns_targeted_and_active_app_window_size() {
        std::thread::spawn(|| {
            crate::window::run_in_background();
            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();
            surface.resized((111, 222), 1.0);
            let native = Arc::new(WindowsNative::new(surface.key(), surface.ui_thread()));

            // No app window open: falls back to the host surface's size.
            let n = native.clone();
            assert_eq!(
                on_worker(move || n.viewport()),
                Size::new(Points(111.0), Points(222.0))
            );

            let open_sized = |id: u32, w: f32, h: f32| {
                let mut opts = OpenWindow::default();
                opts.options = WindowOptions::new(format!("win-{id}"));
                opts.options.default_size = Some(Size::new(Points(w), Points(h)));
                apply(
                    surface,
                    &[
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
                            command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(
                                Box::new(opts),
                            ))),
                        },
                    ],
                );
                let hwnd = crate::app_window::hwnd_of(surface, id).unwrap();
                crate::window::set_cloaked(hwnd, true);
                hwnd
            };

            let _hwnd_a = open_sized(7, 400.0, 300.0);
            let hwnd_b = open_sized(8, 640.0, 480.0);

            // With no target and no focused app window, picks the first app window.
            let n = native.clone();
            let vp = on_worker(move || n.viewport());
            assert!(
                (vp.width.0 - 400.0).abs() <= 1.0 && (vp.height.0 - 300.0).abs() <= 1.0,
                "expected first app window 400x300, got {vp:?}"
            );

            // Targeting window 8 reports window 8's client size.
            let n = native.clone();
            on_worker(move || n.target_window(8)).unwrap();
            let n = native.clone();
            let vp = on_worker(move || n.viewport());
            assert!(
                (vp.width.0 - 640.0).abs() <= 1.0 && (vp.height.0 - 480.0).abs() <= 1.0,
                "expected targeted window 640x480, got {vp:?}"
            );

            // Resetting target to ROOT_ID follows the focused app window (8).
            let n = native.clone();
            on_worker(move || n.target_window(ROOT_ID)).unwrap();
            crate::app_window::tests::set_test_show_state(surface, 8, 2);
            // SAFETY: cloaked test window shown without activating.
            unsafe {
                let _ = ShowWindow(hwnd_b, SW_SHOWNOACTIVATE);
            }
            crate::window::set_foreground(hwnd_b);
            let n = native.clone();
            let vp = on_worker(move || n.viewport());
            assert!(
                (vp.width.0 - 640.0).abs() <= 1.0 && (vp.height.0 - 480.0).abs() <= 1.0,
                "expected focused app window 640x480, got {vp:?}"
            );

            crate::app_window::close_all(surface);
            // SAFETY: destroying the test app host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn back_sends_one_or_two_escapes_matching_windows_dispatch() {
        std::thread::spawn(|| {
            crate::window::run_in_background();
            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();
            surface.record_events();
            let native = Arc::new(WindowsNative::new(surface.key(), surface.ui_thread()));

            // 1. Focused input inside the newest modal (closeOnEscape=true):
            //    must send only ONE Escape so an outer modal stays open.
            apply(
                surface,
                &[
                    MountItem::Create {
                        id: 20,
                        kind: ViewKind::Modal,
                    },
                    MountItem::ModalConfig {
                        id: 20,
                        config: ModalConfig {
                            close_on_escape: true,
                            animation: ModalAnimation::None,
                            ..Default::default()
                        },
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 20,
                        before: None,
                    },
                    MountItem::Create {
                        id: 21,
                        kind: ViewKind::Modal,
                    },
                    MountItem::ModalConfig {
                        id: 21,
                        config: ModalConfig {
                            close_on_escape: true,
                            animation: ModalAnimation::None,
                            ..Default::default()
                        },
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 21,
                        before: None,
                    },
                    MountItem::Create {
                        id: 22,
                        kind: ViewKind::Input,
                    },
                    MountItem::Insert {
                        parent: 21,
                        child: 22,
                        before: None,
                    },
                ],
            );
            let modal_input = surface.view(22).unwrap();
            crate::text_input::config(surface, &modal_input, &InputConfig::default());
            crate::text_input::focus(&modal_input);
            let _ = surface.take_events();

            let n = native.clone();
            on_worker(move || n.back()).unwrap();
            let events = surface.take_events();
            assert!(
                events
                    .iter()
                    .any(|(id, kind, _)| *id == 21 && *kind == EventKind::Dismiss),
                "inner modal should dismiss on first Escape, got {events:?}"
            );
            assert!(
                !events.iter().any(|(id, _, _)| *id == 20),
                "outer modal must remain untouched by a single back(), got {events:?}"
            );

            // Clean up both modals before the next scenario.
            apply(
                surface,
                &[
                    MountItem::Remove { id: 22 },
                    MountItem::Delete { id: 22 },
                    MountItem::Remove { id: 21 },
                    MountItem::Delete { id: 21 },
                    MountItem::Remove { id: 20 },
                    MountItem::Delete { id: 20 },
                ],
            );

            // 2. Focused input in an app window with closeOnEscape=true:
            //    must send only ONE Escape and close the window once.
            let mut opts = OpenWindow::default();
            opts.options = WindowOptions::new("esc-win");
            let mut attrs = WindowAttributes::default();
            attrs.close_on_escape = Some(true);
            opts.options.attributes = attrs;
            apply(
                surface,
                &[
                    MountItem::Create {
                        id: 30,
                        kind: ViewKind::Modal,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 30,
                        before: None,
                    },
                    MountItem::Command {
                        id: 30,
                        command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(Box::new(
                            opts,
                        )))),
                    },
                    MountItem::Create {
                        id: 31,
                        kind: ViewKind::Input,
                    },
                    MountItem::Insert {
                        parent: 30,
                        child: 31,
                        before: None,
                    },
                ],
            );
            let win_hwnd = crate::app_window::hwnd_of(surface, 30).unwrap();
            crate::window::set_cloaked(win_hwnd, true);
            // SAFETY: cloaked test window shown without activating.
            unsafe {
                let _ = ShowWindow(win_hwnd, SW_SHOWNOACTIVATE);
            }
            crate::window::set_foreground(win_hwnd);
            let win_input = surface.view(31).unwrap();
            win_input.state_mut().events.set(EventKind::KeyPress, true);
            crate::text_input::config(surface, &win_input, &InputConfig::default());
            crate::text_input::focus(&win_input);
            let _ = surface.take_events();

            let n = native.clone();
            on_worker(move || n.back()).unwrap();
            let events = surface.take_events();
            let key_press_count = events
                .iter()
                .filter(|(id, kind, _)| *id == 31 && *kind == EventKind::KeyPress)
                .count();
            assert_eq!(
                key_press_count, 1,
                "window with closeOnEscape should receive one Escape, got {events:?}"
            );
            let closed_count = events
                .iter()
                .filter(|(id, kind, payload)| {
                    *id == 30
                        && *kind == EventKind::Window
                        && matches!(
                            payload,
                            EventPayload::Window(e)
                                if matches!(
                                    e.as_ref(),
                                    WindowEvent::Closed {
                                        cause: WindowCloseCause::Escape
                                    }
                                )
                        )
                })
                .count();
            assert_eq!(
                closed_count, 1,
                "window with closeOnEscape should close once, got {events:?}"
            );
            crate::app_window::close_all(surface);

            // 3. Plain focused input with an Escape keybinding keeping focus:
            //    must send only ONE Escape (no second Escape when focus stays).
            surface.root.state_mut().events.set(EventKind::BackPress, true);
            let stroke = Keystroke::parse("Escape", Os::Windows).unwrap();
            let keymap = Arc::new(Keymap::new(vec![KeyBinding::new(
                99,
                stroke,
                When::Always,
                false,
            )]));
            apply(
                surface,
                &[
                    MountItem::Create {
                        id: 40,
                        kind: ViewKind::Input,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 40,
                        before: None,
                    },
                    MountItem::Keymap(keymap),
                ],
            );
            let plain_input = surface.view(40).unwrap();
            crate::text_input::config(surface, &plain_input, &InputConfig::default());
            crate::text_input::focus(&plain_input);
            let _ = surface.take_events();

            let n = native.clone();
            on_worker(move || n.back()).unwrap();
            let events = surface.take_events();
            let cmd_count = events
                .iter()
                .filter(|(_, kind, payload)| {
                    *kind == EventKind::KeyCommand
                        && matches!(payload, EventPayload::Value(PayloadValue::Number(v)) if *v == 99.0)
                })
                .count();
            assert_eq!(
                cmd_count, 1,
                "keybinding consuming Escape must fire once, got {events:?}"
            );
            assert!(
                crate::text_input::focused_in(surface, ROOT_ID).is_some(),
                "input should stay focused when keybinding consumes Escape"
            );
            assert!(
                !events.iter().any(|(_, kind, _)| *kind == EventKind::BackPress),
                "BackPress must not fire when keybinding consumed Escape"
            );

            // 4. Plain focused input without a binding: 1st Escape blurs the
            //    field, 2nd Escape goes back (fires BackPress once).
            crate::keymap::clear(surface);
            let _ = surface.take_events();

            let n = native.clone();
            on_worker(move || n.back()).unwrap();
            let events = surface.take_events();
            assert!(
                crate::text_input::focused_in(surface, ROOT_ID).is_none(),
                "plain input should blur on back()"
            );
            let back_count = events
                .iter()
                .filter(|(_, kind, _)| *kind == EventKind::BackPress)
                .count();
            assert_eq!(
                back_count, 1,
                "plain input blur should be followed by one back press, got {events:?}"
            );

            crate::text_input::stopped(surface);
            crate::app_window::close_all(surface);
            // SAFETY: destroying the test app host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn bounds_and_layout_bounds_handle_transforms_and_hidden_ancestors() {
        std::thread::spawn(|| {
            crate::window::run_in_background();
            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();
            let native = Arc::new(WindowsNative::new(surface.key(), surface.ui_thread()));

            let text_engine = crate::text::DWriteTextEngine::new(Arc::from("Segoe UI"));
            let mut attr = AttributedText::default();
            attr.push("hello", ResolvedTextStyle::default());
            let attr = Arc::new(attr);
            let prepared = text_engine.prepare(&attr);
            let measured = text_engine.measure(&prepared, Some(Points(100.0)));
            let text_layout = text_engine.layout(&prepared, measured);

            apply(
                surface,
                &[
                    MountItem::Create {
                        id: 10,
                        kind: ViewKind::View,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 10,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 10,
                        frame: crate::geom::rect(10.0, 20.0, 200.0, 100.0),
                    },
                    MountItem::Create {
                        id: 11,
                        kind: ViewKind::View,
                    },
                    MountItem::Insert {
                        parent: 10,
                        child: 11,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 11,
                        frame: crate::geom::rect(30.0, 40.0, 50.0, 20.0),
                    },
                    MountItem::Create {
                        id: 12,
                        kind: ViewKind::Text,
                    },
                    MountItem::Insert {
                        parent: 10,
                        child: 12,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 12,
                        frame: crate::geom::rect(5.0, 6.0, 100.0, 24.0),
                    },
                    MountItem::Text {
                        id: 12,
                        text: attr,
                        layout: text_layout,
                        content: crate::geom::rect(0.0, 0.0, 100.0, 24.0),
                    },
                ],
            );

            let expected_layout = crate::geom::rect(40.0, 60.0, 50.0, 20.0);
            let n = native.clone();
            assert_eq!(on_worker(move || n.bounds(11)), Some(expected_layout));
            let n = native.clone();
            assert_eq!(
                on_worker(move || n.layout_bounds(11)),
                Some(expected_layout)
            );
            let n = native.clone();
            assert!(on_worker(move || n.text_bounds(12, 0, 5)).is_some());

            // CSS transform (translateX + scale) changes visual bounds() while
            // layout_bounds() keeps the untransformed layout frame.
            let mut child_t = Transform::IDENTITY;
            child_t.push(TransformKind::TranslateX, 25.0);
            child_t.push(TransformKind::Scale, 2.0);
            let mut parent_t = Transform::IDENTITY;
            parent_t.push(TransformKind::TranslateY, 15.0);
            apply(
                surface,
                &[
                    MountItem::ViewStyle {
                        id: 10,
                        style: Box::new(ViewStyle {
                            transform: parent_t,
                            ..ViewStyle::default()
                        }),
                    },
                    MountItem::ViewStyle {
                        id: 11,
                        style: Box::new(ViewStyle {
                            transform: child_t,
                            ..ViewStyle::default()
                        }),
                    },
                ],
            );
            let n = native.clone();
            assert_eq!(
                on_worker(move || n.layout_bounds(11)),
                Some(expected_layout)
            );
            let n = native.clone();
            assert_eq!(
                on_worker(move || n.bounds(11)),
                Some(crate::geom::rect(40.0, 65.0, 100.0, 40.0))
            );

            // Hiding the view itself returns None from bounds/layout_bounds.
            apply(
                surface,
                &[MountItem::ViewStyle {
                    id: 11,
                    style: Box::new(ViewStyle {
                        hidden: true,
                        ..ViewStyle::default()
                    }),
                }],
            );
            let n = native.clone();
            assert_eq!(on_worker(move || n.bounds(11)), None);
            let n = native.clone();
            assert_eq!(on_worker(move || n.layout_bounds(11)), None);

            // Unhiding child and hiding parent suppresses child and text bounds.
            apply(
                surface,
                &[
                    MountItem::ViewStyle {
                        id: 11,
                        style: Box::new(ViewStyle::default()),
                    },
                    MountItem::ViewStyle {
                        id: 10,
                        style: Box::new(ViewStyle {
                            hidden: true,
                            ..ViewStyle::default()
                        }),
                    },
                ],
            );
            let n = native.clone();
            assert_eq!(on_worker(move || n.bounds(11)), None);
            let n = native.clone();
            assert_eq!(on_worker(move || n.layout_bounds(11)), None);
            let n = native.clone();
            assert_eq!(on_worker(move || n.text_bounds(12, 0, 5)), None);

            // Concealed ancestor also suppresses bounds/layout_bounds/text_bounds.
            apply(
                surface,
                &[MountItem::ViewStyle {
                    id: 10,
                    style: Box::new(ViewStyle::default()),
                }],
            );
            surface.view(10).unwrap().state_mut().concealed = true;
            let n = native.clone();
            assert_eq!(on_worker(move || n.bounds(11)), None);
            let n = native.clone();
            assert_eq!(on_worker(move || n.layout_bounds(11)), None);
            let n = native.clone();
            assert_eq!(on_worker(move || n.text_bounds(12, 0, 5)), None);

            // SAFETY: destroying the test app host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn scroll_room_reports_vertical_horizontal_mirrored_and_disabled() {
        let viewport = Size::new(Points(200.0), Points(100.0));

        // Vertical scroll view.
        let mut s = ScrollState::default();
        s.content = Size::new(Points(300.0), Points(500.0));
        s.y = Points(120.0);
        assert_eq!(
            scroll_room_in(&s, viewport, false),
            (Points(120.0), Points(280.0))
        );
        assert_eq!(
            scroll_room_in(&s, viewport, true),
            (Points(0.0), Points(0.0))
        );

        // Horizontal scroll view.
        let mut h = ScrollState::default();
        h.horizontal = true;
        h.content = Size::new(Points(600.0), Points(100.0));
        h.x = Points(150.0);
        assert_eq!(
            scroll_room_in(&h, viewport, true),
            (Points(150.0), Points(250.0))
        );
        assert_eq!(
            scroll_room_in(&h, viewport, false),
            (Points(0.0), Points(0.0))
        );

        // Mirrored RTL horizontal scroll view swaps (back, on).
        h.mirrored = true;
        assert_eq!(
            scroll_room_in(&h, viewport, true),
            (Points(250.0), Points(150.0))
        );

        // Disabled scroll view reports zero room.
        h.behavior.enabled = false;
        assert_eq!(
            scroll_room_in(&h, viewport, true),
            (Points(0.0), Points(0.0))
        );

        // End-to-end through WindowsNative::scroll_room on mounted views.
        std::thread::spawn(|| {
            crate::window::run_in_background();
            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();
            let native = Arc::new(WindowsNative::new(surface.key(), surface.ui_thread()));
            apply(
                surface,
                &[
                    MountItem::Create {
                        id: 2,
                        kind: ViewKind::Scroll,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 2,
                        frame: crate::geom::rect(0.0, 0.0, 200.0, 100.0),
                    },
                    MountItem::ScrollContent {
                        id: 2,
                        size: Size::new(Points(200.0), Points(400.0)),
                    },
                    MountItem::Create {
                        id: 3,
                        kind: ViewKind::View,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 3,
                        before: None,
                    },
                ],
            );
            surface
                .view(2)
                .unwrap()
                .state_mut()
                .scroll
                .as_mut()
                .unwrap()
                .y = Points(75.0);
            let n = native.clone();
            assert_eq!(
                on_worker(move || n.scroll_room(2, false)),
                Some((Points(75.0), Points(225.0)))
            );
            let n = native.clone();
            assert_eq!(on_worker(move || n.scroll_room(3, false)), None);

            // Disabled via ScrollBehavior.
            apply(
                surface,
                &[MountItem::ScrollBehavior {
                    id: 2,
                    behavior: Box::new(ScrollBehavior {
                        enabled: false,
                        ..Default::default()
                    }),
                }],
            );
            let n = native.clone();
            assert_eq!(
                on_worker(move || n.scroll_room(2, false)),
                Some((Points(0.0), Points(0.0)))
            );

            // SAFETY: destroying the test app host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn did_settle_preserves_double_click_interval() {
        use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;

        // SAFETY: plain system query.
        let max_interval = Duration::from_millis(unsafe { GetDoubleClickTime() }.into());
        let settle = max_interval + Duration::from_millis(200);

        let native = WindowsNative::new(0, UiThread::current());
        assert_eq!(native.click_count(10.0, 20.0), 1);

        // Simulate a settle longer than the system double-click interval:
        // shifting `time` forward by the settle duration keeps the next click
        // a double click.
        {
            let mut last = native.last_click.lock().unwrap();
            last.as_mut().unwrap().time -= settle;
        }
        native.did_settle(settle);
        assert_eq!(native.click_count(10.0, 20.0), 2);

        // Without did_settle, waiting past the double-click time resets to 1.
        {
            let mut last = native.last_click.lock().unwrap();
            last.as_mut().unwrap().time -= settle;
        }
        assert_eq!(native.click_count(10.0, 20.0), 1);
    }

    #[test]
    fn opening_reflects_window_show_state() {
        std::thread::spawn(|| {
            crate::window::run_in_background();
            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();
            let native = Arc::new(WindowsNative::new(surface.key(), surface.ui_thread()));

            let n = native.clone();
            assert!(!on_worker(move || n.opening()));

            let hwnd = crate::app_window::tests::open_test_window(surface, 7, None);
            crate::window::set_cloaked(hwnd, true);
            // Starts in ShowState::Waiting.
            let n = native.clone();
            assert!(on_worker(move || n.opening()));

            // Hidden before first show is not waited on.
            apply(
                surface,
                &[MountItem::Command {
                    id: 7,
                    command: Command::Desktop(Box::new(DesktopCommand::Request(
                        WindowRequest::Hide,
                    ))),
                }],
            );
            let n = native.clone();
            assert!(!on_worker(move || n.opening()));

            // Showing again while still Waiting reports opening.
            apply(
                surface,
                &[MountItem::Command {
                    id: 7,
                    command: Command::Desktop(Box::new(DesktopCommand::Request(
                        WindowRequest::Show,
                    ))),
                }],
            );
            let n = native.clone();
            assert!(on_worker(move || n.opening()));

            // ShowState::Opening still reports opening.
            crate::app_window::tests::set_test_show_state(surface, 7, 1);
            let n = native.clone();
            assert!(on_worker(move || n.opening()));

            // ShowState::Opened reports done.
            crate::app_window::tests::set_test_show_state(surface, 7, 2);
            let n = native.clone();
            assert!(!on_worker(move || n.opening()));

            crate::app_window::close_all(surface);
            // SAFETY: destroying the test app host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn system_menu_open_reflects_edit_menu_state() {
        std::thread::spawn(|| {
            crate::window::run_in_background();
            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();
            let native = Arc::new(WindowsNative::new(surface.key(), surface.ui_thread()));

            apply(
                surface,
                &[
                    MountItem::Create {
                        id: 2,
                        kind: ViewKind::Input,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                ],
            );
            let field = surface.view(2).unwrap();

            let n = native.clone();
            assert!(!on_worker(move || n.system_menu_open()));

            crate::text_input::open_edit_menu(
                surface,
                &field,
                crate::geom::rect(10.0, 10.0, 80.0, 24.0),
                &[EditAction::Copy],
            );
            // Drain WM_NSH_MENU so the worker pump does not enter TrackPopupMenuEx's
            // modal menu loop in non-interactive test environments.
            let mut msg = MSG::default();
            // SAFETY: removes queued WM_NSH_MENU on this thread's test host window.
            unsafe {
                let _ = PeekMessageW(
                    &mut msg,
                    Some(surface.hwnd()),
                    crate::window::WM_NSH_MENU,
                    crate::window::WM_NSH_MENU,
                    PM_REMOVE,
                );
            }

            let n = native.clone();
            assert!(on_worker(move || n.system_menu_open()));

            let n = native.clone();
            on_worker(move || n.close_menu()).unwrap();

            let n = native.clone();
            assert!(!on_worker(move || n.system_menu_open()));

            crate::text_input::stopped(surface);
            // SAFETY: destroying the test app host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_screenshot_waits_for_the_images_still_loading() {
        std::thread::spawn(|| {
            // A red square the server sends half a second after it is asked.
            let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64" fill="#f00"/></svg>"##;
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/red.svg", listener.local_addr().unwrap());
            std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 1024];
                let _ = stream.read(&mut request);
                std::thread::sleep(Duration::from_millis(500));
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{svg}",
                    svg.len()
                );
            });

            crate::window::run_in_background();
            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();
            let scale = crate::window::dpi(surface.hwnd()) as f32 / 96.0;
            surface.resized(
                ((200.0 * scale).round() as u32, (200.0 * scale).round() as u32),
                scale,
            );
            apply(
                surface,
                &[
                    MountItem::Create {
                        id: 2,
                        kind: ViewKind::Image,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 2,
                        frame: crate::geom::rect(0.0, 0.0, 100.0, 100.0),
                    },
                ],
            );
            let view = surface.view(2).unwrap();
            crate::image::set(
                surface,
                &view,
                Some(&ImageSource {
                    uri: url.as_str().into(),
                    ..Default::default()
                }),
                ResizeMode::Stretch,
                &ImageOptions::default(),
            );
            assert_eq!(
                crate::image::loading(&surface.root),
                vec![url.clone()],
                "delayed HTTP image should be reported as loading"
            );

            let native = WindowsNative::new(surface.key(), surface.ui_thread());
            let png = on_worker(move || native.screenshot()).expect("a screenshot");
            assert!(
                crate::image::loading(&surface.root).is_empty(),
                "image should have finished loading before screenshot returned"
            );
            let img = image::load_from_memory(&png).unwrap().into_rgba8();
            let (width, height) = (img.width(), img.height());
            // The middle of the 100x100 image view in the 200x200 surface: red.
            let pixel = img.get_pixel(width / 4, height / 4).0;
            assert_eq!(pixel, [255, 0, 0, 255], "{width}x{height}");

            // SAFETY: destroying the test app host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        })
        .join()
        .unwrap();
    }
}
