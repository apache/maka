//! One surface: an engine thread and the views it mounts on the window's
//! (main) thread.
//!
//! The engine thread hands each commit to [`Sink`], which queues it and
//! posts one wake-up message to the window ([`crate::window::WM_NSH_WAKE`]);
//! the main thread drains the queue and applies every batch in order
//! ([`Surface::drain`]). Native animations and JS frame requests run on the
//! window's frame ticker ([`crate::window::Ticker`], paced by the
//! compositor) while there is something to do; while nothing composes (a
//! locked or remote session) no frames are ticked, and the times animations
//! end are kept with a timer instead ([`Surface::keep_deadline`]). Drawing
//! is coalesced: changes invalidate the window and `WM_PAINT` draws the
//! tree once ([`crate::render::frame`]).

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use crossbeam_channel::{Receiver, Sender};
use nsh_core::{
    Bounds, Command, EventKind, EventPayload, MountBatch, MountItem, NodeId, Points, ROOT_ID, Size,
};
use nsh_engine::{
    Engine, EngineConfig, EngineControl, Environment, MainThreadTask, MountSink,
    shader::{PixelFormat, Renderer},
};
use rustc_hash::FxHashMap;
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::ScreenToClient,
};

use crate::{
    animation::UiAnimation,
    mount::Mounter,
    text::DWriteTextEngine,
    view::{Hosted, InvalidateTarget, NshView, WeakView},
};

/// What the engine thread sends the main thread.
enum Message {
    // The app's text size travels with the batch that uses it. Never
    // write it into the environment reported back to the engine.
    Batch(MountBatch, Option<f32>),
    /// An app error, as text, and whether the app did not start
    /// ([`nsh_engine::AppErrorKind::Load`]).
    Error(String, bool),
    Frame,
    HotUpdateFailed,
    /// The engine laid a root out at this size ([`MountSink::resized`],
    /// [`MountSink::root_resized`]).
    Resized(NodeId, Size<Points>),
    Handled(u64),
    /// A function the app runs on the main thread
    /// ([`MountSink::run_on_main_thread`]), after the batches before it.
    Run(MainThreadTask),
}

#[derive(Default)]
enum ShaderDevice {
    #[default]
    Unopened,
    Opening {
        result: Receiver<Option<Renderer>>,
        published: Arc<AtomicBool>,
    },
    Open(Option<Rc<Renderer>>),
}

/// How long the main thread waits for the layout at a new window size
/// (a frame at 60 Hz): see [`Surface::resized`].
const RESIZE_WAIT: std::time::Duration = std::time::Duration::from_millis(16);

/// How long after a deadline the timer that keeps it fires
/// ([`Surface::keep_deadline`]): more than a frame, so while the compositor
/// paces frames the ticker's always comes first.
const LATE: f64 = 0.05;

/// How long a test's app waits for the ticker's frame before one runs
/// without it ([`Surface::keep_deadline`]): a frame at 60 Hz.
const TEST_FRAME: f64 = 1.0 / 60.0;

thread_local! {
    /// The surfaces of this thread, by key.
    static SURFACES: RefCell<FxHashMap<u64, Weak<Surface>>> = RefCell::default();
}

static NEXT_KEY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Forwards batches from the engine thread to the main thread.
pub(crate) struct Sink {
    /// The window to wake (an `HWND` as an integer: window handles may be
    /// used from any thread, `PostMessage` is thread-safe).
    hwnd: Arc<std::sync::atomic::AtomicIsize>,
    tx: Sender<Message>,
    /// A wake-up is on its way: no need for another.
    pending: Arc<AtomicBool>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Sink {
    fn send(&self, message: Message) {
        let _ = self.tx.send(message);
        if !self.pending.swap(true, Ordering::AcqRel) {
            crate::window::wake(self.hwnd.load(Ordering::Acquire));
            if let Some(wake) = &self.wake {
                wake();
            }
        }
    }
}

impl MountSink for Sink {
    /// Tab follows the tree, not the paint order `zIndex` changes (#6276).
    fn needs_tree_order_on_restack(&self) -> bool {
        true
    }

    fn submit(&self, batch: MountBatch) {
        self.send(Message::Batch(batch, None));
    }

    fn submit_with_app_environment(
        &self,
        batch: MountBatch,
        app: &nsh_engine::HostEnvironment,
        _height: Option<Option<Points>>,
    ) {
        self.send(Message::Batch(batch, app.font_scale));
    }

    fn report_error(&self, message: &str) {
        self.send(Message::Error(message.to_owned(), false));
    }

    fn report(&self, error: &nsh_engine::AppError) {
        let load = error.kind == nsh_engine::AppErrorKind::Load;
        self.send(Message::Error(error.to_string(), load));
    }

    fn request_frame(&self) {
        self.send(Message::Frame);
    }

    fn hot_update_failed(&self) {
        self.send(Message::HotUpdateFailed);
    }

    fn resized(&self, size: Size<Points>) {
        self.send(Message::Resized(ROOT_ID, size));
    }

    fn root_resized(&self, id: NodeId, size: Size<Points>) {
        self.send(Message::Resized(id, size));
    }

    fn handled(&self, events: u64) {
        self.send(Message::Handled(events));
    }

    fn run_on_main_thread(&self, task: MainThreadTask) {
        self.send(Message::Run(task));
    }
}

/// Called on every frame with the frame's time (seconds) until it is done
/// ([`Surface::on_frame`]): returns what it has left.
pub(crate) type FrameClient = Box<dyn FnMut(&Rc<Surface>, f64) -> Next>;

/// What a frame client has left after a frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Next {
    /// Nothing: it is not called again.
    Done,
    /// Drawing only (a shader, a fade): the next frame, when there is one.
    Frame,
    /// Something that changes the app's state ends at this time (seconds,
    /// the frames' clock: a view detached, an event sent): it is called by
    /// then even while no frames are ticked ([`Surface::keep_deadline`]),
    /// and on every frame until then.
    At(f64),
}

impl From<bool> for Next {
    /// Whether it wants the next frame, for drawing only.
    fn from(more: bool) -> Self {
        if more { Next::Frame } else { Next::Done }
    }
}

/// Called with the new size (points) when the surface is resized.
pub(crate) type ResizeHandler = Box<dyn Fn(f32, f32)>;

/// A window shortcut: true if it took the key (down).
pub(crate) type ShortcutHandler = Box<dyn Fn(&crate::input::KeyEvent) -> bool>;

/// Called when the app reports a fatal error (development hosts show it).
pub(crate) type ErrorHandler = Box<dyn Fn(&str)>;

/// Receives top-level window activation on the UI thread.
pub(crate) type ActivationHandler = Box<dyn Fn(bool) + Send>;

/// `WM_TIMER` identifier for bounded swap-chain setup/draw retries on a window
/// HWND (matches `chrome::RECHECK_TIMER` convention).
pub(crate) const RETRY_TIMER: usize = 0x4e53_4852;

/// Bounded retry delays (ms) after recoverable swap-chain setup/draw failures.
/// The first retry is posted immediately (`0` ms) so invalid `Present1` dirty
/// rectangles recover on the next turn; subsequent retries use `SetTimer`
/// backoff totalling ~2.9 s to span a typical Windows GPU TDR (~2 s).
pub(crate) const RETRY_DELAYS_MS: &[u32] = &[0, 50, 100, 250, 500, 1_000, 1_000];

/// Schedules the next bounded retry on `hwnd` via immediate `WM_NSH_PAINT`
/// (`delay == 0`) or `SetTimer(hwnd, RETRY_TIMER, delay)`. Returns `false` once
/// the retry budget is exhausted or the OS cannot arm the timer.
pub(crate) fn schedule_retry(
    hwnd: HWND,
    attempts: &Cell<u8>,
    armed: &Cell<bool>,
    invalid: &Cell<bool>,
) -> bool {
    if hwnd.is_invalid() {
        armed.set(false);
        invalid.set(false);
        return false;
    }
    let attempt = attempts.get() as usize;
    let Some(&delay) = RETRY_DELAYS_MS.get(attempt) else {
        armed.set(false);
        invalid.set(false);
        return false;
    };
    attempts.set(attempts.get().saturating_add(1));
    if delay == 0 {
        // SAFETY: posting a custom wake message to a live window of this thread.
        let posted = unsafe {
            windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(hwnd),
                crate::window::WM_NSH_PAINT,
                windows::Win32::Foundation::WPARAM(0),
                windows::Win32::Foundation::LPARAM(0),
            )
            .is_ok()
        };
        if posted {
            armed.set(true);
            invalid.set(true);
            return true;
        }
    }
    let timer_ms = delay.max(50);
    // SAFETY: arming a timer on a live window of this thread.
    let id = unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetTimer(Some(hwnd), RETRY_TIMER, timer_ms, None)
    };
    if id != 0 {
        armed.set(true);
        invalid.set(true);
        true
    } else {
        armed.set(false);
        invalid.set(false);
        false
    }
}

/// True once `attempts` used the whole retry budget. Another window's device
/// loss neither refills it nor asks an exhausted window to paint again.
pub(crate) fn retry_exhausted(attempts: &Cell<u8>) -> bool {
    attempts.get() as usize >= RETRY_DELAYS_MS.len()
}

/// New damage: a window not waiting on a retry gets its whole budget again.
/// Device loss on another window does not come this way
/// ([`Surface::invalidate_after_device_lost`], `app_window::device_lost`), or
/// windows invalidating each other would refill each other's budget forever.
pub(crate) fn refill_retry_budget(attempts: &Cell<u8>, armed: &Cell<bool>) {
    if armed.get() {
        return;
    }
    #[cfg(test)]
    if attempts.get() > 0 {
        BUDGETS_REFILLED.with(|n| n.set(n.get() + 1));
        if HANDLING_DEVICE_LOSS.with(Cell::get) > 0 {
            REFILLED_BY_DEVICE_LOSS.with(|n| n.set(n.get() + 1));
        }
    }
    attempts.set(0);
}

#[cfg(test)]
thread_local! {
    /// Spent retry budgets [`refill_retry_budget`] gave back on this thread.
    static BUDGETS_REFILLED: Cell<u32> = const { Cell::new(0) };
    /// Those of them given back while a device loss was handled.
    static REFILLED_BY_DEVICE_LOSS: Cell<u32> = const { Cell::new(0) };
    /// How many device losses this thread is handling ([`HandlingDeviceLoss`]).
    static HANDLING_DEVICE_LOSS: Cell<u32> = const { Cell::new(0) };
}

/// The spent retry budgets given back on this thread so far, and how many of
/// them while a device loss was handled.
#[cfg(test)]
pub(crate) fn budgets_refilled() -> (u32, u32) {
    (
        BUDGETS_REFILLED.with(Cell::get),
        REFILLED_BY_DEVICE_LOSS.with(Cell::get),
    )
}

/// A device loss is being handled on this thread until it is dropped.
#[cfg(test)]
pub(crate) struct HandlingDeviceLoss(());

#[cfg(test)]
impl HandlingDeviceLoss {
    pub(crate) fn enter() -> Self {
        HANDLING_DEVICE_LOSS.with(|n| n.set(n.get() + 1));
        Self(())
    }
}

#[cfg(test)]
impl Drop for HandlingDeviceLoss {
    fn drop(&mut self) {
        HANDLING_DEVICE_LOSS.with(|n| n.set(n.get() - 1));
    }
}

/// Kills any armed [`RETRY_TIMER`] on `hwnd` without resetting the retry counter.
pub(crate) fn disarm_retry(hwnd: HWND, armed: &Cell<bool>) {
    if armed.replace(false) && !hwnd.is_invalid() {
        // SAFETY: cancelling a timer on this window if armed.
        let _ =
            unsafe { windows::Win32::UI::WindowsAndMessaging::KillTimer(Some(hwnd), RETRY_TIMER) };
    }
}

/// Cancels any armed [`RETRY_TIMER`] on `hwnd` and resets the retry counter.
pub(crate) fn cancel_retry(hwnd: HWND, attempts: &Cell<u8>, armed: &Cell<bool>) {
    disarm_retry(hwnd, armed);
    attempts.set(0);
}

/// One engine and its views.
pub(crate) struct Surface {
    pub(crate) terminal_active: Cell<Option<bool>>,
    pub(crate) terminal_quit: Cell<bool>,
    pub(crate) terminal_focus_generation: Cell<u64>,
    pub(crate) terminal_wake: RefCell<Option<Arc<dyn Fn() + Send + Sync>>>,
    key: u64,
    /// The UI thread the surface was made on: where work that finishes
    /// elsewhere returns to.
    ui_thread: crate::window::UiThread,
    /// The root view (node [`ROOT_ID`]): fills the window.
    pub(crate) root: NshView,
    /// Views by node id, and what mounting needs between items.
    pub(crate) mounter: RefCell<Mounter>,
    /// The views by node id (the mounter's, readable while it applies a
    /// batch).
    views: Rc<crate::mount::Views>,
    /// The native animation graph.
    pub(crate) anim: RefCell<UiAnimation>,
    /// Stacks, screens and modals.
    pub(crate) nav: RefCell<crate::navigation::Nav>,
    /// Pointer input state ([`crate::input`]).
    pub(crate) input: crate::input::Input,
    /// Keyboard focus of custom views, and their raw key events
    /// ([`crate::keyboard`]).
    pub(crate) keyboard: crate::keyboard::Keyboard,
    /// Native file-drop destinations.
    pub(crate) file_drop: crate::file_drop::State,
    engine: RefCell<Option<Engine>>,
    control: RefCell<Option<EngineControl>>,
    #[cfg(test)]
    recorded_events: RefCell<Option<Vec<(NodeId, EventKind, EventPayload)>>>,
    #[cfg(test)]
    recorded_environments: RefCell<Option<Vec<Environment>>>,
    /// The URLs the app was launched with, for the next engine to start
    /// ([`Surface::set_launch_links`]).
    launch_links: RefCell<Vec<String>>,
    rx: RefCell<Option<Receiver<Message>>>,
    pending: RefCell<Arc<AtomicBool>>,
    /// The queue is being drained ([`Surface::drain`]).
    draining: Cell<bool>,
    /// A wake-up came while the queue was drained or a batch applied
    /// ([`Surface::drain`]): the queue is drained again once it is done.
    drain_deferred: Cell<bool>,
    /// What the app asked of its windows that runs once the drain is over
    /// ([`crate::app_window::run_requests`]).
    pub(crate) window_requests: crate::app_window::Requests,
    /// A [`Surface::stop`] arrived while `mounter` or `nav` was borrowed and
    /// was deferred to [`Self::ui_thread`].
    stop_deferred: Cell<bool>,
    pub(crate) portal: std::cell::OnceCell<crate::compose::Portal>,
    /// The engine sink and frame scheduler post to this HWND. A portal
    /// uses a message-only HWND so it has no Win32 airspace.
    hwnd: Arc<std::sync::atomic::AtomicIsize>,
    /// Pixels per point.
    scale: Cell<f32>,
    /// Size of the window's client area in pixels.
    pixels: Cell<(u32, u32)>,
    /// The window's swap chain ([`crate::render::frame`]).
    pub(crate) swap: RefCell<Option<crate::gfx::SwapChain>>,
    /// The scale the swap chain's target bitmap was made for.
    pub(crate) target_scale: Cell<f32>,
    /// Only the invisible keyboard sink being edited synchronously.
    typing_sink: Cell<Option<usize>>,
    /// A paint is requested.
    invalid: Cell<bool>,
    /// A frame is being drawn ([`Surface::paint`]).
    painting: Cell<bool>,
    /// A release arrived while a frame was being drawn and will run once the
    /// frame exits if the window is still hidden or minimized.
    pending_release: Cell<bool>,
    /// A paint was requested while a frame was drawn: asked for again
    /// once it is done (the request made inside `WM_PAINT` does not come
    /// back as another `WM_PAINT`).
    repaint: Cell<bool>,
    /// Consecutive recoverable swap-chain/draw retry attempts for this window.
    retry_count: Cell<u8>,
    /// True while a retry (`WM_NSH_PAINT` or `RETRY_TIMER`) is armed.
    retry_armed: Cell<bool>,
    /// What changed since the last frame ([`Damage`]).
    damage: Damage,
    /// The change stamp of the last request to draw the whole window
    /// ([`Surface::whole_change`]).
    whole_change: Cell<u64>,
    /// The environment the engine was last told about.
    pub(crate) environment: Cell<Environment>,
    /// The app's override for platform-drawn labels in this batch.
    app_font_scale: Cell<Option<f32>>,
    /// The app's appearance (`nsh.json`, `setColorScheme`): what is drawn
    /// follows it over the environment's color scheme, which stays the
    /// system's ([`crate::system::dark`]).
    pub(crate) appearance: Cell<nsh_core::platform::Appearance>,
    /// Whether the running app set `appearance` itself. Until then it is the
    /// launch value (`AppOptions::appearance`, or what an app before it
    /// left), which the engine does not know: it hears that one as the
    /// system's.
    pub(crate) appearance_set: Cell<bool>,
    /// The embedding app's light or dark mode
    /// ([`crate::AppView::set_appearance`]), which stands in for the
    /// system's (`None`: the system's).
    pub(crate) host_dark: Cell<Option<bool>>,
    /// The embedding app's locale and text size, standing in for the
    /// system's ([`crate::AppView::set_locale`], `set_font_scale`).
    pub(crate) host_environment: Cell<nsh_core::platform::HostEnvironment>,
    /// The embedding app's theme overrides
    /// ([`crate::AppView::set_theme_overrides`]): sent to every engine the
    /// surface starts, before its first frame.
    pub(crate) host_tokens: RefCell<Option<nsh_engine::Tokens>>,
    /// JS asked for a display frame.
    js_frame: Cell<bool>,
    /// The performance monitor, while it measures ([`crate::fps`]).
    fps: RefCell<Option<Rc<crate::fps::Fps>>>,
    /// How the performance monitor shows (`setFpsMode`), now and whenever
    /// it shows later.
    fps_mode: Cell<nsh_core::FpsMode>,
    /// The left button went down on the monitor's panel: its release is
    /// the panel's too.
    fps_pressed: Cell<bool>,
    /// Paces animation frames while something animates.
    ticker: RefCell<Option<crate::window::Ticker>>,
    /// Extra frame clients (transitions, glides, spinners): called on every
    /// frame until they are done, each with its deadline ([`Next::At`]; a
    /// new one's is when it was added).
    frame_clients: RefCell<Vec<(FrameClient, Option<f64>)>>,
    /// Finite deadline added between frames to a client already in
    /// `frame_clients` as drawing-only ([`Surface::note_frame_deadline`]),
    /// cleared once [`Surface::step_frame_clients`] collects fresh returns.
    pending_deadline: Cell<Option<f64>>,
    /// Number of clients asking for a lower rate this frame and their
    /// highest rate. A single other client needs the display's full rate.
    capped_frames: Cell<(usize, f32)>,
    /// The deadline the scheduled timer waits for
    /// ([`Surface::keep_deadline`]).
    keeper: Cell<Option<f64>>,
    /// The model of the app the agent's steps see: a test session's (`nsh
    /// test --target windows`), or a development session's (`nsh test --attach`).
    #[cfg(feature = "dev")]
    test_model: RefCell<Option<std::sync::Arc<nsh_testing::agent::Model>>>,
    /// Whether a test drives the app (`nsh test --target windows`), not only an
    /// attached session's steps ([`Surface::testing`]).
    #[cfg(feature = "dev")]
    testing: Cell<bool>,
    /// How far the animation clock is from the time since the surface was
    /// made: what the test's holds of the app's clock leave behind, so that
    /// the animations go on from where they stood ([`Surface::clock`]).
    #[cfg(feature = "dev")]
    held_by: Cell<f64>,
    /// The time of the current (last) frame (seconds since the surface was
    /// made).
    now: Cell<f64>,
    /// The frame running now is a display frame, not a deadline's step
    /// without one ([`Surface::display_frame`]).
    drawn: Cell<bool>,
    /// The last key's time ([`Surface::event_time`]): keys never go back.
    key_time: Cell<f64>,
    epoch: std::time::Instant,
    on_error: RefCell<Option<ErrorHandler>>,
    /// What a packaged app does when its bundle fails to load
    /// ([`Surface::set_load_failed`]).
    on_load_failed: RefCell<Option<ErrorHandler>>,
    on_hot_update_failed: RefCell<Option<Box<dyn Fn()>>>,
    /// The GPU device shader views render with, opened when the first
    /// shader is mounted. Only the current request's receiver can deliver.
    shader_device: RefCell<ShaderDevice>,
    /// The GPU views' renderers and their frame client ([`crate::gpu_view`]).
    pub(crate) gpu: RefCell<crate::gpu_view::SurfaceGpu>,
    /// A one-shot retry of a published open that found a busy view.
    shader_retry: Cell<bool>,
    /// A one-shot retry of [`crate::gpu_view::ready`] when `gpu` was borrowed.
    pub(crate) gpu_ready_retry: Cell<bool>,
    /// The views whose shader or backdrop filter reads what is behind them
    /// (`sample_backdrop` / `backdropFilter`), stored as weak view handles so
    /// per-root queries prune dead readers without depending on `NodeId` reuse
    /// ([`crate::shader::backdrop_areas_in`]).
    pub(crate) backdrop_readers: RefCell<Vec<WeakView>>,
    /// The buffer a see-through window's frame collects its backdrops'
    /// placements in, kept between frames ([`Surface::keep_backdrops`]).
    backdrop_places: RefCell<Vec<crate::compose::Placement>>,
    /// Where `asset:/` image URIs resolve ([`crate::image::set_asset_base`]).
    pub(crate) asset_base: RefCell<Option<crate::image::AssetBase>>,
    pub(crate) on_activation: RefCell<Option<ActivationHandler>>,
    active: Cell<bool>,
    pub(crate) image_assets: RefCell<Option<nsh_core::image::loader::ReadAsset>>,
    /// The engine's sounds and players ([`crate::audio`]).
    pub(crate) audio: crate::audio::Speaker,
    /// System Media Transport Controls ([`crate::media_session`]).
    pub(crate) media_session: crate::media_session::Session,
    /// The disk cache of downloaded images ([`crate::image::set_disk_cache`]).
    pub(crate) image_cache: RefCell<Option<nsh_core::image::DiskCache>>,
    /// The roots the app's `<Image>` files are read under
    /// ([`nsh_engine::Engine::media_files`]).
    pub(crate) media_files: RefCell<Arc<nsh_core::access::MediaFiles>>,
    /// Videos, web views and registered native components.
    pub(crate) native: crate::native::NativeState,
    pub(crate) window_modifiers: std::cell::OnceCell<crate::WindowModifiers>,
    /// The app's keyboard shortcuts ([`crate::keymap`]).
    pub(crate) keymap: crate::keymap::KeymapState,
    /// Hosted items drawn by the last frame ([`Hosted::placed`]).
    placed: RefCell<Vec<(Rc<dyn Hosted>, RECT)>>,
    /// The window's composition while it has web views (each holds it).
    composition: RefCell<Weak<crate::compose::Composition>>,
    /// The composition this surface's tree hangs on: a transparent
    /// window's own, made with the window and kept with it
    /// ([`AppOptions::transparent`](crate::AppOptions::transparent)); the
    /// host's nested composition while embedded; a fresh own
    /// composition after leaving an embedding. `None`: the HWND swap
    /// chain.
    pub(crate) base: RefCell<Option<Rc<crate::compose::Composition>>>,
    /// The host surface and component view this surface is shown in,
    /// set only while its tree is nested in that host's composition
    /// ([`Surface::embed_under`], cleared by [`Surface::leave_embedded`]
    /// and [`Surface::detach_embedded`]): its window then takes no
    /// pointer where the host draws over its view. Written by those
    /// transitions (and cleared by them when not embedded), on this
    /// surface's UI thread.
    pub(crate) embedded_in: RefCell<Option<(Weak<Surface>, NodeId)>>,
    /// The window was made composition-shown (`base` at creation, a
    /// transparent top-level window or an NSH host's child): leaving an
    /// embedding puts its own composition back as `base` (installed as
    /// `composition()` only when it had one at embed time or hosted
    /// items need one now). A plain Win32 parent's child has none and
    /// keeps its HWND swap chain.
    pub(crate) own_composition: Cell<bool>,
    /// The surface had a composition (`composition()` was `Some`) when
    /// it was embedded: leaving restores one only then (or when hosted
    /// items need one), so a surface that drew partial frames before
    /// embedding draws them again after.
    had_composition: Cell<bool>,
    /// Host surfaces waiting for this surface to let go (see
    /// `note_host_waiting`): woken by the next transplant of it.
    waiting_hosts: RefCell<Vec<Weak<Surface>>>,
    /// `composition` was installed by a transplant restore (the surface
    /// had one before embedding, or hosted items need one at leave)
    /// rather than by [`Surface::compose`] for a hosted item: only the
    /// latter is released when its last hosted item closes
    /// ([`Surface::note_host_closed`]), so partial frames resume.
    composition_restored: Cell<bool>,
    /// Surfaces nested in this surface's composition
    /// ([`Surface::embed_under`]), kept by `transplant` as they nest
    /// and leave.
    nested: RefCell<Vec<Weak<Surface>>>,
    /// Composed items (web views) drawn by the last frame.
    composed: RefCell<Vec<Rc<dyn Hosted>>>,
    /// The window's chrome: title bar, menus ([`crate::chrome`]).
    pub(crate) chrome: crate::chrome::Chrome,
    /// A top-level window that has not shown yet: its first show paints it
    /// before DWM composites it ([`crate::app::show_main`]).
    pub(crate) main_unshown: Cell<bool>,
    /// The surface is the standalone app's ([`crate::app::run_app`]'s
    /// view), not one embedded in another app, which keeps its lifecycle.
    pub(crate) standalone: Cell<bool>,
    /// Called after the surface is resized (development overlays).
    pub(crate) on_resized: RefCell<Vec<ResizeHandler>>,
    /// The engine missed the deadline of a resize ([`RESIZE_WAIT`]): later
    /// resizes do not wait until it reports one done.
    resize_late: Cell<bool>,
    /// Keys the window takes before anything focused sees them (the
    /// standalone app's full screen, the dev host's reload).
    pub(crate) shortcuts: RefCell<Vec<ShortcutHandler>>,
    generation: Cell<u64>,
    events_handled: Cell<u64>,
    pub(crate) input_paused: Cell<bool>,
    pub(crate) blurring_for_pause: Cell<bool>,
    pub(crate) paused_focus: RefCell<Option<NodeId>>,
    /// The app's own windows besides this one (`Window.open`).
    pub(crate) windows: RefCell<Vec<Rc<crate::app_window::AppWindow>>>,
    /// The popup windows its windows' anchored overlays show in
    /// ([`crate::popup`]).
    pub(crate) popups: crate::popup::Popups,
    /// The app's taskbar badge count, reapplied when its buttons are made anew.
    pub(crate) notification_badge: Cell<u32>,
    /// The app's icon, an `.ico` file, for its own windows' title bars and
    /// taskbar buttons (a top-level app's [`AppOptions::icon`](crate::AppOptions::icon)).
    pub(crate) icon: RefCell<Option<std::path::PathBuf>>,
    /// The root view the input being handled is in: a window of the app's
    /// own's ([`crate::app_window::enter`]), or [`Surface::root`].
    pub(crate) input_root: RefCell<Option<NshView>>,
}

/// Why a surface could not be nested (see [`Surface::embed_under`]).
pub(crate) enum EmbedRefusal {
    /// A frame owns the surface: retry at the next frame.
    Busy,
    /// Another view holds the surface: nest when it lets go.
    HeldByOther,
    /// The host chain cycles back to this surface: never.
    Cycle,
    /// Nesting could not be made: no portal or nested composition, or
    /// the surface is not composition-shown.
    Failed(windows::core::Error),
}

impl From<windows::core::Error> for EmbedRefusal {
    fn from(err: windows::core::Error) -> Self {
        EmbedRefusal::Failed(err)
    }
}

impl Surface {
    /// A surface with no app and no window yet.
    pub(crate) fn new(environment: Environment) -> Rc<Surface> {
        let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
        let root = NshView::new(ROOT_ID, nsh_core::ViewKind::View);
        let mounter = Mounter::new(root.clone());
        let surface = Rc::new(Surface {
            terminal_active: Cell::new(None),
            terminal_quit: Cell::new(false),
            terminal_focus_generation: Cell::new(0),
            terminal_wake: RefCell::new(None),
            key,
            ui_thread: crate::window::UiThread::current(),
            root: root.clone(),
            views: mounter.views.clone(),
            mounter: RefCell::new(mounter),
            anim: RefCell::new(UiAnimation::default()),
            nav: RefCell::default(),
            input: Default::default(),
            keyboard: Default::default(),
            file_drop: Default::default(),
            engine: RefCell::new(None),
            control: RefCell::new(None),
            #[cfg(test)]
            recorded_events: RefCell::new(None),
            #[cfg(test)]
            recorded_environments: RefCell::new(None),
            launch_links: RefCell::new(Vec::new()),
            rx: RefCell::new(None),
            pending: RefCell::new(Arc::new(AtomicBool::new(false))),
            draining: Cell::new(false),
            drain_deferred: Cell::new(false),
            window_requests: Default::default(),
            stop_deferred: Cell::new(false),
            portal: Default::default(),
            hwnd: Arc::new(std::sync::atomic::AtomicIsize::new(0)),
            scale: Cell::new(1.0),
            pixels: Cell::new((0, 0)),
            swap: RefCell::new(None),
            fps: RefCell::new(None),
            fps_pressed: Cell::new(false),
            fps_mode: Cell::new(nsh_engine::perf::mode_by_env().unwrap_or_default()),
            target_scale: Cell::new(0.0),
            typing_sink: Cell::new(None),
            invalid: Cell::new(false),
            painting: Cell::new(false),
            pending_release: Cell::new(false),
            repaint: Cell::new(false),
            retry_count: Cell::new(0),
            retry_armed: Cell::new(false),
            // The first frame draws everything.
            damage: Damage::new_full(ROOT_ID),
            whole_change: Cell::new(0),
            environment: Cell::new(environment),
            app_font_scale: Cell::default(),
            appearance: Cell::default(),
            appearance_set: Cell::new(false),
            host_dark: Cell::new(None),
            host_environment: Cell::default(),
            host_tokens: RefCell::new(None),
            js_frame: Cell::new(false),
            ticker: RefCell::new(None),
            frame_clients: RefCell::default(),
            pending_deadline: Cell::new(None),
            capped_frames: Cell::default(),
            keeper: Cell::new(None),
            #[cfg(feature = "dev")]
            test_model: RefCell::default(),
            #[cfg(feature = "dev")]
            testing: Cell::new(false),
            #[cfg(feature = "dev")]
            held_by: Cell::new(0.0),
            now: Cell::new(0.0),
            drawn: Cell::new(false),
            key_time: Cell::new(f64::MIN),
            epoch: std::time::Instant::now(),
            on_error: RefCell::new(None),
            on_load_failed: RefCell::new(None),
            on_hot_update_failed: RefCell::new(None),
            shader_device: RefCell::default(),
            gpu: RefCell::default(),
            shader_retry: Cell::new(false),
            gpu_ready_retry: Cell::new(false),
            backdrop_readers: RefCell::default(),
            backdrop_places: RefCell::default(),
            asset_base: RefCell::new(None),
            image_assets: RefCell::new(None),
            on_activation: RefCell::new(None),
            active: Cell::new(false),
            audio: Default::default(),
            media_session: Default::default(),
            image_cache: RefCell::new(None),
            media_files: RefCell::default(),
            native: Default::default(),
            window_modifiers: Default::default(),
            keymap: Default::default(),
            placed: RefCell::default(),
            composition: RefCell::default(),
            base: RefCell::default(),
            embedded_in: RefCell::default(),
            own_composition: Cell::new(false),
            had_composition: Cell::new(false),
            waiting_hosts: RefCell::default(),
            composition_restored: Cell::new(false),
            nested: RefCell::default(),
            composed: RefCell::default(),
            on_resized: RefCell::default(),
            resize_late: Cell::new(false),
            shortcuts: RefCell::default(),
            generation: Cell::new(0),
            events_handled: Cell::new(0),
            input_paused: Cell::new(false),
            blurring_for_pause: Cell::new(false),
            paused_focus: RefCell::new(None),
            windows: RefCell::default(),
            popups: Default::default(),
            notification_badge: Cell::new(0),
            icon: RefCell::default(),
            input_root: RefCell::default(),
            chrome: Default::default(),
            main_unshown: Cell::new(true),
            standalone: Cell::new(false),
        });
        SURFACES.with(|s| s.borrow_mut().insert(key, Rc::downgrade(&surface)));
        let weak = Rc::downgrade(&surface);
        root.set_invalidate(Rc::new(move |target| {
            if let Some(surface) = weak.upgrade() {
                match target {
                    InvalidateTarget::All => surface.invalidate_main(),
                    InvalidateTarget::View(view) => surface.invalidate_view(view),
                    InvalidateTarget::ViewRect(view, rect) => {
                        surface.invalidate_view_rect(view, rect)
                    }
                    InvalidateTarget::DetachedRect(rect) => surface.invalidate_detached_rect(rect),
                }
            }
        }));
        surface
    }

    /// The device, or `None` while it opens or if none opened. A mounted
    /// shader's current layer is started when the device arrives; navigation
    /// never replays a transition.
    pub(crate) fn shader_renderer(&self) -> Option<Rc<Renderer>> {
        let mut device = self.shader_device.borrow_mut();
        match &*device {
            ShaderDevice::Open(renderer) => return renderer.clone(),
            ShaderDevice::Opening { .. } => return None,
            ShaderDevice::Unopened => {}
        }
        let (tx, result) = crossbeam_channel::bounded(1);
        let published = Arc::new(AtomicBool::new(false));
        *device = ShaderDevice::Opening {
            result,
            published: published.clone(),
        };
        drop(device);
        let hwnd = self.hwnd.clone();
        Renderer::open(PixelFormat::Bgra, move |renderer| {
            if tx.send(renderer).is_err() {
                return;
            }
            // A bounded channel can observe a reserved but not yet written
            // slot. Only a completed send may be collected on the UI thread.
            published.store(true, Ordering::Release);
            crate::window::wake_shader(hwnd.load(Ordering::Acquire));
        });
        None
    }

    fn collect_shader_renderer(&self) {
        if self.stop_deferred.get() {
            return;
        }
        let device = self.shader_device.borrow();
        let ShaderDevice::Opening { result, published } = &*device else {
            return;
        };
        if !published.load(Ordering::Acquire) || self.shader_retry.get() {
            return;
        }
        let Some(views) = self.views.try_shader_views() else {
            // A native hit test or drawing callback can pump a nested loop.
            // Keep the result in its slot until all live views can be visited.
            drop(device);
            self.shader_retry.set(true);
            let key = self.key;
            if !crate::input::after_ms(16, move || {
                if let Some(surface) = Surface::by_key(key) {
                    surface.shader_retry.set(false);
                    surface.shader_ready();
                }
            }) {
                self.shader_retry.set(false);
            }
            return;
        };
        let renderer = result.try_recv().expect("published renderer result");
        drop(device);
        self.install_shader_renderer(renderer, views);
    }

    fn install_shader_renderer(&self, renderer: Option<Renderer>, views: Vec<NshView>) {
        let renderer = renderer.map(Rc::new);
        *self.shader_device.borrow_mut() = ShaderDevice::Open(renderer.clone());
        if let Some(renderer) = renderer {
            for view in views {
                crate::shader::renderer_opened(self, &view, &renderer);
            }
        } else {
            self.control(EngineControl::shaders_unavailable);
        }
    }

    /// Wakes the window from any thread (`WM_NSH_SHADER_READY`): the GPU
    /// views' render thread has events or frames for it
    /// ([`crate::gpu_view::ready`]).
    pub(crate) fn gpu_waker(&self) -> impl Fn() + Send + Sync + 'static {
        let hwnd = self.hwnd.clone();
        move || crate::window::wake_shader(hwnd.load(Ordering::Acquire))
    }

    /// A worker wake never changes the engine's wake flag. A nested message
    /// during a batch or resize drain leaves delivery to its outer drain.
    pub(crate) fn shader_ready(&self) {
        if !self.draining.get() {
            self.collect_shader_renderer();
        }
    }

    /// Settles [`Surface::shader_renderer`] as opened without a device, as
    /// on a machine with none (tests open no GPU device).
    #[cfg(test)]
    pub(crate) fn without_shader_renderer(&self) {
        *self.shader_device.borrow_mut() = ShaderDevice::Open(None);
    }

    /// A drawing fixture without a running message loop needs the settled
    /// device, not the fallback used during startup.
    #[cfg(test)]
    pub(crate) fn wait_for_shader_renderer(&self) -> bool {
        let _ = self.shader_renderer();
        let renderer = match &*self.shader_device.borrow() {
            ShaderDevice::Open(renderer) => return renderer.is_some(),
            ShaderDevice::Opening { result, .. } => result
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("device open completed"),
            ShaderDevice::Unopened => panic!("device open did not start"),
        };
        let available = renderer.is_some();
        self.install_shader_renderer(
            renderer,
            self.views.try_shader_views().expect("idle fixture"),
        );
        available
    }

    /// The surface with `key`, if it is alive.
    pub(crate) fn by_key(key: u64) -> Option<Rc<Surface>> {
        SURFACES
            .try_with(|s| s.try_borrow().ok()?.get(&key).and_then(Weak::upgrade))
            .ok()
            .flatten()
    }

    pub(crate) fn activation_changed(&self, active: bool) {
        if self.active.replace(active) != active
            && let Some(handler) = &*self.on_activation.borrow()
        {
            handler(active);
        }
    }
    /// The live surfaces of this thread.
    pub(crate) fn all() -> Vec<Rc<Surface>> {
        // `try_with` / `try_borrow`: a system event hook (`presence::cloak_event`)
        // or late callback may call in while the thread is ending (after its
        // surfaces thread-local was destroyed) or while `SURFACES` is mutably
        // borrowed; a panic across an `extern "system"` callback aborts the
        // process.
        SURFACES
            .try_with(|s| {
                s.try_borrow()
                    .map(|map| map.values().filter_map(Weak::upgrade).collect())
                    .unwrap_or_default()
            })
            .unwrap_or_default()
    }

    /// The UI thread it lives on ([`crate::window::UiThread::invoke`] runs closures there).
    pub(crate) fn ui_thread(&self) -> crate::window::UiThread {
        self.ui_thread
    }

    /// Its key ([`Surface::by_key`]).
    pub(crate) fn key(&self) -> u64 {
        self.key
    }

    /// The empty buffer for the next see-through frame's backdrop
    /// placements.
    pub(crate) fn take_backdrops(&self) -> Vec<crate::compose::Placement> {
        std::mem::take(&mut *self.backdrop_places.borrow_mut())
    }

    /// Keeps the buffer of a frame's backdrop placements, emptied, so the
    /// next frame fills it again without allocating.
    pub(crate) fn keep_backdrops(&self, mut placed: Vec<crate::compose::Placement>) {
        placed.clear();
        *self.backdrop_places.borrow_mut() = placed;
    }

    /// The window receiving engine and frame messages (invalid before attachment).
    pub(crate) fn hwnd(&self) -> HWND {
        HWND(self.hwnd.load(Ordering::Acquire) as *mut _)
    }

    pub(crate) fn display_hwnd(&self) -> HWND {
        self.portal
            .get()
            .map_or_else(|| self.hwnd(), crate::compose::Portal::owner)
    }

    pub(crate) fn placed(&self) -> bool {
        self.portal.get().is_none_or(|p| p.placement().is_some())
    }

    pub(crate) fn paintable(&self) -> bool {
        self.placed() && crate::window::is_paintable(self.display_hwnd())
    }

    /// Attaches the surface to its window.
    pub(crate) fn set_hwnd(&self, hwnd: HWND) {
        self.hwnd.store(hwnd.0 as isize, Ordering::Release);
        *self.swap.borrow_mut() = None;
    }

    /// Pixels per point.
    pub(crate) fn scale(&self) -> f32 {
        self.scale.get()
    }

    /// The client area in pixels.
    pub(crate) fn pixel_size(&self) -> (u32, u32) {
        self.pixels.get()
    }

    /// The surface's size in points.
    pub(crate) fn size(&self) -> (f32, f32) {
        let s = self.root.state();
        (s.frame.size.width.0, s.frame.size.height.0)
    }

    /// The current frame's time (seconds, the animation clock).
    pub(crate) fn now(&self) -> f64 {
        self.now.get()
    }

    /// Monotonic wall-clock time since the surface was made (milliseconds),
    /// unaffected by manual test-clock pauses (for wall-clock timers such as
    /// hover repick debouncing).
    pub(crate) fn real_now_ms(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64() * 1000.0
    }

    /// True while a display frame runs, false while a deadline steps
    /// without one: what a frame callback starting an animation's clock
    /// counts as its first frame (`transition::Live::step_frame`).
    pub(crate) fn display_frame(&self) -> bool {
        self.drawn.get()
    }

    /// Seconds since the surface was made (the animation clock). While a test
    /// holds the app's clock (`nsh test`'s `clock.pause()`,
    /// [`Surface::held_clock`]), it is the engine's clock from where it was
    /// held: the animations stand still until the test moves the clock, and
    /// go on from where they stood once it lets go, the real time that
    /// passed meanwhile not counting ([`Surface::held_by`]).
    pub(crate) fn clock(&self) -> f64 {
        let real = self.epoch.elapsed().as_secs_f64();
        #[cfg(not(feature = "dev"))]
        {
            real
        }
        #[cfg(feature = "dev")]
        {
            let model = self.test_model.borrow();
            if let Some(model) = model.as_ref() {
                if let Some(held) = self.held_clock(model) {
                    return held;
                }
                if let Some(released) = model.take_release() {
                    // The holds ended where the engine's clock got to: what
                    // it moved through them counts, the real time does not.
                    // (All that ended since this clock was last read with no
                    // hold on: one that began before that does not lose it.)
                    self.held_by.set(self.held_by.get() + released.by());
                }
            }
            real + self.held_by.get()
        }
    }

    /// The animation clock while a test holds the app's manual clock
    /// (`model`): where this one stood when the hold began, on
    /// [`Surface::held_by`]'s clock, plus what the engine's clock did since,
    /// which is only what the test moved it (`clock.runFor`), so a frame it
    /// runs comes out at that time. Where this one stood includes what the
    /// holds before it left, which no frame has taken yet: a hold can begin
    /// before one reads this clock without a hold on. `None` when no test
    /// holds it.
    #[cfg(feature = "dev")]
    fn held_clock(&self, model: &nsh_testing::agent::Model) -> Option<f64> {
        let held = model.hold()?;
        let then = held.at.saturating_duration_since(self.epoch).as_secs_f64()
            + self.held_by.get()
            + model.release_by();
        let now = model.clock()?.now();
        Some(then + now.saturating_duration_since(held.clock).as_secs_f64())
    }

    /// When a key message posted at `time` (`GetMessageTime`,
    /// `GetTickCount`'s milliseconds; `None` for input the backend made,
    /// timed now) happened, in milliseconds on [`Self::clock`], the clock of
    /// the touches' timestamps. The tick count is 32 bits and wraps after
    /// 49.7 days, so only its distance back from now is used, never its
    /// value. It is as precise as the system tick (about 16 ms), and never
    /// earlier than the key before: a release read just across a tick from
    /// its press would otherwise be timed before it.
    pub(crate) fn event_time(&self, time: Option<u32>) -> f64 {
        use windows::Win32::System::SystemInformation::GetTickCount;
        let now = self.clock() * 1000.0;
        let at = match time {
            // SAFETY: a plain query.
            Some(time) => now - message_age(unsafe { GetTickCount() }, time),
            None => now,
        };
        let at = at.max(self.key_time.get());
        self.key_time.set(at);
        at
    }

    /// Measures the surface's frames and commits from now on; one
    /// `nsh::fps` line a second ([`crate::fps`]). The ticker then runs on
    /// every refresh.
    pub(crate) fn enable_fps(self: &Rc<Self>) {
        if self.fps.borrow().is_some() {
            return;
        }
        let fps = Rc::new(crate::fps::Fps::new());
        self.control(|c| c.set_perf_monitor(Some(fps.monitor.clone())));
        *self.fps.borrow_mut() = Some(fps);
        self.invalidate_fps_panel(None);
        self.uncap();
        self.ensure_ticking();
    }

    /// Stops measuring ([`Surface::enable_fps`]), taking its panel off.
    pub(crate) fn disable_fps(&self) {
        if let Some(fps) = self.fps.take() {
            self.control(|c| c.set_perf_monitor(None));
            self.invalidate_fps_panel(fps.shown.get());
        }
    }

    /// How the performance monitor's panel shows (`setFpsMode`).
    pub(crate) fn set_fps_mode(&self, mode: nsh_core::FpsMode) {
        if self.fps_mode.replace(mode) != mode {
            let shown = self.fps().and_then(|f| f.shown.get());
            self.invalidate_fps_panel(shown);
        }
    }

    /// The window the monitor's panel shows in: the main window while it
    /// shows, else the first window of the app's own (with the app's
    /// `<Window>`s the main window stays hidden).
    fn fps_panel_window(&self) -> Option<NodeId> {
        if crate::window::is_paintable(self.hwnd()) {
            return None;
        }
        crate::app_window::ids(self).first().copied()
    }

    /// The width (DIPs) of the window the panel shows in.
    fn fps_panel_width(&self, window: Option<NodeId>) -> f32 {
        match window.and_then(|id| crate::app_window::root_view(self, id)) {
            Some(root) => root.state().frame.size.width.0,
            None => self.size().0,
        }
    }

    /// Draws the monitor's panel last in a frame of `window` (`None`: the
    /// main window), `width` DIPs wide, when the panel shows there
    /// ([`crate::fps::draw`]).
    pub(crate) fn draw_fps_panel(&self, gfx: &crate::gfx::Gfx, window: Option<NodeId>, width: f32) {
        if let Some(fps) = self.fps()
            && self.fps_mode.get() != nsh_core::FpsMode::Hidden
            && window == self.fps_panel_window()
        {
            crate::fps::draw(gfx, &fps, self.fps_mode.get(), width);
        }
    }

    /// A press at DIP point `(x, y)` of `window` (`None`: the main
    /// window): on the monitor's panel it collapses or expands it and is
    /// taken (`true`).
    pub(crate) fn press_fps_panel(&self, window: Option<NodeId>, x: f32, y: f32) -> bool {
        let Some(rect) = self.fps().and_then(|f| f.shown.get()) else {
            return false;
        };
        if window != self.fps_panel_window() || !crate::fps::contains(rect, x, y) {
            return false;
        }
        self.set_fps_mode(crate::fps::toggled(self.fps_mode.get()));
        self.fps_pressed.set(true);
        true
    }

    /// The left button's release: `true` when its press was on the
    /// monitor's panel ([`Surface::press_fps_panel`]), so not the app's.
    pub(crate) fn release_fps_panel(&self) -> bool {
        self.fps_pressed.replace(false)
    }

    /// Asks for the monitor's panel to be drawn again: where it was
    /// (`shown`) and where it shows now.
    fn invalidate_fps_panel(&self, shown: Option<crate::view::WindowRect>) {
        let window = self.fps_panel_window();
        let now = self.fps.borrow().as_ref().and_then(|_| {
            crate::fps::panel_rect(self.fps_mode.get(), self.fps_panel_width(window))
        });
        for rect in [shown, now].into_iter().flatten() {
            match window.and_then(|id| crate::app_window::hwnd_of(self, id)) {
                Some(hwnd) => {
                    crate::app_window::invalidate_area(self, hwnd, rect);
                }
                None => self.invalidate_area(rect),
            }
        }
    }

    /// The performance monitor, while one measures.
    pub(crate) fn fps(&self) -> Option<Rc<crate::fps::Fps>> {
        self.fps.borrow().clone()
    }

    /// Starts `config`'s app, replacing what ran.
    pub(crate) fn start(self: &Rc<Self>, mut config: EngineConfig) {
        self.stop();
        crate::image::set_assets(self, config.assets.clone());
        // The main window's state and the displays are known from the
        // first frame on (an embedded surface's window is the host's).
        let top_level = self.portal.get().is_none() && crate::window_state::top_level(self.hwnd());
        if top_level {
            crate::window_state::report_main(self);
        }
        let displays = top_level.then(crate::window_state::displays);
        let mut env = self.environment.get();
        // The app that ran may have left an appearance it forced, which is a
        // launch value to the one that starts.
        if self.appearance_set.replace(false) {
            env.color_scheme = self.appearance.get().resolve(env.color_scheme);
            self.environment.set(env);
        }
        config.viewport = env.window;
        config.environment = env;
        // A test session's app: the test's storage, network and trace.
        #[cfg(feature = "dev")]
        if let Some(model) = &*self.test_model.borrow() {
            model.set_up_engine(&mut config);
        }
        let (tx, rx) = crossbeam_channel::unbounded();
        let pending = Arc::new(AtomicBool::new(false));
        let sink = Sink {
            hwnd: self.hwnd.clone(),
            tx,
            pending: pending.clone(),
            wake: self.terminal_wake.borrow().clone(),
        };
        *self.rx.borrow_mut() = Some(rx);
        *self.pending.borrow_mut() = pending;
        let family = crate::text::ui_family();
        // The embedding app's theme overrides are in the first frame, and
        // the launch URL is the app's address when its code first runs
        // (`UrlScheme.url()`).
        let tokens = self.host_tokens.borrow().clone();
        let launch = self.launch_links.take();
        let setup = |control: &EngineControl| {
            if tokens.is_some() {
                control.set_tokens(tokens);
            }
            if let Some(displays) = displays {
                control.set_displays(displays);
            }
            for url in launch {
                crate::linking::dispatch(control, url);
            }
        };
        match Engine::start_with(config, move || DWriteTextEngine::new(family), sink, setup) {
            Ok(engine) => {
                // The app's downloaded images go through its disk cache.
                crate::image::set_disk_cache(self, engine.image_cache());
                *self.media_files.borrow_mut() = engine.media_files();
                // The test moves its clock through the engine.
                #[cfg(feature = "dev")]
                if let Some(model) = &*self.test_model.borrow() {
                    model.engine_started(engine.control());
                }
                if let Some(fps) = &*self.fps.borrow() {
                    engine.control().set_perf_monitor(Some(fps.monitor.clone()));
                }
                *self.control.borrow_mut() = Some(engine.control());
                *self.engine.borrow_mut() = Some(engine);
            }
            Err(err) => {
                log::error!("cannot start the engine: {err}");
                if let Some(handler) = &*self.on_error.borrow() {
                    handler(&err.to_string());
                }
            }
        }
    }

    /// Stops the app and removes its views. If `mounter` or `nav` is currently
    /// borrowed on this thread (e.g. a synchronous close during `mounter.apply`),
    /// defers teardown to [`Self::ui_thread`] instead of panicking on a double
    /// borrow.
    pub(crate) fn stop(&self) {
        if self.mounter.try_borrow_mut().is_err() || self.nav.try_borrow_mut().is_err() {
            if !self.stop_deferred.replace(true) {
                let key = self.key;
                self.ui_thread.invoke(move || {
                    if let Some(surface) = Surface::by_key(key)
                        && surface.stop_deferred.replace(false)
                    {
                        surface.stop();
                    }
                });
            }
            return;
        }
        self.stop_deferred.set(false);
        self.generation.set(self.generation.get().wrapping_add(1));
        self.blurring_for_pause.set(false);
        self.paused_focus.borrow_mut().take();
        if matches!(*self.shader_device.borrow(), ShaderDevice::Opening { .. }) {
            *self.shader_device.borrow_mut() = ShaderDevice::Unopened;
        }
        crate::quit_request::stopped(self);
        crate::text_input::stopped(self);
        // Dropping the engine joins its thread.
        self.control.borrow_mut().take();
        self.engine.borrow_mut().take();
        self.rx.borrow_mut().take();
        self.mounter.borrow_mut().clear();
        self.native.clear();
        crate::image::set_assets(self, None);
        // Closing/stopping the surface drops composed items with their views
        // rather than calling `placed(None)` during teardown (`close_all`
        // notifies `lifecycle_changed` -> `visibility_changed`). If the window
        // keeps its own composition tree (`base`, e.g. on reload or stop),
        // also detach any composed visuals from the tree so the old app's last
        // frame cannot linger over the next screen. Take the list before
        // dropping it so `self.composed` is not borrowed if a dropped item
        // re-enters.
        let old_composed = self.composed.take();
        let had_composed = !old_composed.is_empty();
        drop(old_composed);
        if had_composed && let Some(c) = self.composition().or_else(|| self.base.borrow().clone()) {
            c.arrange(&[], &[]);
        }
        crate::gpu_view::clear(self);
        crate::system::clear(self);
        self.media_session.clear();
        *self.anim.borrow_mut() = UiAnimation::default();
        self.nav.borrow_mut().reset();
        crate::canvas::cancel_offscreen(self.key);
        crate::text::clear_selected_for(self.key);
        crate::selectable_view::clear_for(self.key);
        crate::input::reset(self);
        crate::text_input::stopped(self);
        crate::keymap::clear(self);
        self.js_frame.set(false);
        self.resize_late.set(false);
        self.frame_clients.borrow_mut().clear();
        self.ticker.borrow_mut().take();
        self.events_handled.set(0);
        crate::tray::destroyed(self.hwnd());
        self.pending_deadline.set(None);
        crate::app_window::close_all(self);
        self.window_requests.clear();
        self.invalidate();
    }

    #[cfg(feature = "terminal")]
    pub(crate) fn running(&self) -> bool {
        self.engine.borrow().is_some()
    }

    /// Calls `f` with the engine's control, if an app runs.
    pub(crate) fn control(&self, f: impl FnOnce(&EngineControl)) {
        if let Some(control) = &*self.control.borrow() {
            f(control);
        }
    }

    /// Sets the URLs the app was launched with (`EventKind::UrlScheme`: links
    /// and files), which the next engine to start applies before the app's
    /// code first runs.
    pub(crate) fn set_launch_links(&self, urls: Vec<String>) {
        *self.launch_links.borrow_mut() = urls;
    }

    /// Sends an event to JS.
    pub(crate) fn event(&self, id: NodeId, kind: EventKind, payload: EventPayload) {
        // An activation makes any unanswered context request stale.
        if matches!(
            kind,
            EventKind::Menu | EventKind::Press | EventKind::AccessibilityAction
        ) {
            self.chrome.context_area.take();
        }
        #[cfg(test)]
        if let Some(log) = self.recorded_events.borrow_mut().as_mut() {
            log.push((id, kind, payload));
            return;
        }
        self.control(|c| {
            c.dispatch_event(id, kind, payload);
        });
    }

    pub(crate) fn events_sent(&self) -> u64 {
        self.control
            .borrow()
            .as_ref()
            .map_or(0, EngineControl::events_sent)
    }

    pub(crate) fn events_handled(&self) -> u64 {
        self.events_handled.get()
    }

    pub(crate) fn input_barrier(
        self: &Rc<Self>,
        done: impl FnOnce(Result<(), String>) + Send + 'static,
    ) {
        Self::step_input_barrier(self, self.generation.get(), false, Box::new(done));
    }

    fn step_input_barrier(
        self: &Rc<Self>,
        generation: u64,
        blurred: bool,
        done: Box<dyn FnOnce(Result<(), String>) + Send>,
    ) {
        let Some(control) = self.control.borrow().clone() else {
            done(Err("the UI engine is not running".into()));
            return;
        };
        let key = self.key;
        let ui_thread = self.ui_thread;
        let sent_before = control.events_sent();
        control.advance_clock(std::time::Duration::ZERO, move || {
            ui_thread.invoke(move || {
                let Some(surface) =
                    Self::by_key(key).filter(|surface| surface.generation.get() == generation)
                else {
                    done(Err("the UI engine changed while pausing input".into()));
                    return;
                };
                surface.drain();
                if surface.events_sent() != sent_before
                    || surface.events_handled() < surface.events_sent()
                    || crate::text_input::has_pending_auto_focus(&surface)
                {
                    Self::step_input_barrier(&surface, generation, blurred, done);
                    return;
                }
                if crate::text_input::has_pending(&surface) {
                    crate::text_input::disarm(&surface);
                    done(Err("pending input has no editable focus target".into()));
                    return;
                }
                if !blurred && surface.input_paused.get() {
                    *surface.paused_focus.borrow_mut() =
                        crate::text_input::focused(&surface).map(|view| view.id());
                    surface.blurring_for_pause.set(true);
                    crate::text_input::blur_all(&surface);
                    surface.blurring_for_pause.set(false);
                    if surface.events_sent() != sent_before {
                        Self::step_input_barrier(&surface, generation, true, done);
                        return;
                    }
                }
                crate::text_input::disarm(&surface);
                done(Ok(()));
            });
        });
    }

    /// A queue as an engine's ([`Surface::start`]'s sink) for a test
    /// without one: what it is sent wakes the window and is drained there.
    #[cfg(test)]
    pub(crate) fn queue_for_test(&self) -> Sink {
        let (tx, rx) = crossbeam_channel::unbounded();
        let pending = Arc::new(AtomicBool::new(false));
        *self.rx.borrow_mut() = Some(rx);
        *self.pending.borrow_mut() = pending.clone();
        Sink {
            hwnd: self.hwnd.clone(),
            tx,
            pending,
            wake: None,
        }
    }

    /// Records events passed to [`Surface::event`] instead of forwarding them
    /// to an engine, for unit tests without a running engine.
    #[cfg(test)]
    pub(crate) fn record_events(&self) {
        *self.recorded_events.borrow_mut() = Some(Vec::new());
    }

    /// Drains events recorded since [`Surface::record_events`] or the last call.
    #[cfg(test)]
    pub(crate) fn take_events(&self) -> Vec<(NodeId, EventKind, EventPayload)> {
        self.recorded_events
            .borrow_mut()
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// Records environments passed to [`Surface::set_environment`] when they change.
    #[cfg(test)]
    pub(crate) fn record_environments(&self) {
        *self.recorded_environments.borrow_mut() = Some(Vec::new());
    }

    /// Drains environments recorded since [`Surface::record_environments`] or the last call.
    #[cfg(test)]
    pub(crate) fn take_environments(&self) -> Vec<Environment> {
        self.recorded_environments
            .borrow_mut()
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn retry_state_for_test(&self) -> (u8, bool) {
        (self.retry_count.get(), self.retry_armed.get())
    }

    /// The view of node `id`.
    pub(crate) fn view(&self, id: NodeId) -> Option<NshView> {
        self.views.get(id)
    }

    /// The view of node `id`, or `None` while the view table is borrowed.
    pub(crate) fn try_view(&self, id: NodeId) -> Option<NshView> {
        self.views.try_get(id).flatten()
    }

    /// Reports fatal app errors to an embedding, development, or `<PluginSurface>` host.
    pub(crate) fn set_error_handler(&self, f: ErrorHandler) {
        *self.on_error.borrow_mut() = Some(f);
    }

    /// Runs `f` when the app's bundle fails to load: no JS of it runs, so
    /// nothing will open its windows ([`crate::app::run_app`] reports it and
    /// quits rather than leave a process with no window).
    pub(crate) fn set_load_failed(&self, f: ErrorHandler) {
        *self.on_load_failed.borrow_mut() = Some(f);
    }

    /// Runs `f` when a hot update could not be applied in place.
    #[cfg(feature = "dev")]
    pub(crate) fn set_hot_update_failed(&self, f: impl Fn() + 'static) {
        *self.on_hot_update_failed.borrow_mut() = Some(Box::new(f));
    }

    /// The text size the app is showing, including its own override.
    pub(crate) fn font_scale(&self) -> f32 {
        self.app_font_scale
            .get()
            .unwrap_or_else(|| self.environment.get().font_scale)
    }

    /// Updates the environment and tells the engine.
    pub(crate) fn set_environment(&self, mut environment: Environment) {
        // The embedding app's settings over the system's.
        self.host_environment.get().apply(&mut environment);
        if self.environment.replace(environment) != environment {
            #[cfg(test)]
            if let Some(log) = self.recorded_environments.borrow_mut().as_mut() {
                log.push(environment);
            }
            self.control(|c| c.set_environment(environment));
            crate::native::sync_plugin_environment(self, environment);
            crate::system::environment_applied(self);
        }
    }

    /// Updates the environment's network reachability without re-applying
    /// appearance chrome.
    pub(crate) fn set_network(&self, network: nsh_core::platform::Network) {
        let mut env = self.environment.get();
        if env.network == network {
            return;
        }
        env.network = network;
        self.environment.set(env);
        self.control(|c| c.set_environment(env));
    }

    /// The size and scale of the window the app shows: its primary window's,
    /// else this surface's ([`Self::window_environment`]).
    fn app_window(&self) -> (Size<Points>, f32) {
        crate::app_window::primary(self).unwrap_or_else(|| {
            let s = self.root.state();
            (s.frame.size, self.scale.get())
        })
    }

    /// The scale the app sees as `pixelRatio()`: its primary window's, not
    /// the hidden host window's, which sits on whichever monitor it was
    /// made on.
    pub(crate) fn app_scale(&self) -> f32 {
        self.app_window().1
    }

    /// Tells the engine the window size and scale the app sees
    /// (`windowSize()`, `pixelRatio()`, the size classes): its primary
    /// window's, the first of its own windows still open
    /// ([`crate::app_window::primary`]), as the user resizes it, else this
    /// surface's (an embedded view, or a host whose app shows no window).
    /// The host's own window never shows: reporting its size would leave
    /// the app's layout at the host's size whatever the user does with the
    /// window they see.
    pub(crate) fn window_environment(&self) {
        let (size, scale) = self.app_window();
        let mut env = self.environment.get();
        if env.window == size && env.pixel_ratio == scale {
            return;
        }
        env.window = size;
        env.pixel_ratio = scale;
        // Only the size changed: the appearance stays as it was applied
        // (`set_environment` applies it again), which a live resize would
        // otherwise do on every step.
        self.environment.set(env);
        self.control(|c| c.set_environment(env));
    }

    /// The window's client area is `pixels` big at `scale` pixels per point.
    pub(crate) fn resized(self: &Rc<Self>, pixels: (u32, u32), scale: f32) {
        self.pixels.set(pixels);
        // No area (an embedding app gave the view none; a minimized window
        // does not come here, `window::sync_size`): nothing is drawn, and the
        // app keeps its size, as on the other platforms. Laid out
        // at 0 x 0 it would see `windowSize` collapse and lay itself out
        // twice, there and back, for a size nobody sees.
        if pixels.0 == 0 || pixels.1 == 0 {
            return;
        }
        let scale_changed = (self.scale.replace(scale) - scale).abs() > f32::EPSILON;
        let width = pixels.0 as f32 / scale;
        let height = pixels.1 as f32 / scale;
        {
            let mut s = self.root.state_mut();
            if !scale_changed && s.frame.size.width.0 == width && s.frame.size.height.0 == height {
                return;
            }
            s.frame.size.width.0 = width;
            s.frame.size.height.0 = height;
        }
        if scale_changed {
            crate::shader::scale_changed(&self.root);
            crate::gpu_view::scale_changed(self);
        } else {
            crate::shader::resized(&self.root);
        }
        self.control(|c| c.resize(Size::new(Points(width), Points(height))));
        self.window_environment();
        crate::navigation::surface_resized(self, width, height);
        crate::system::surface_resized(self, width, height);
        for f in self.on_resized.borrow().iter() {
            f(width, height);
        }
        self.await_layout(ROOT_ID, Size::new(Points(width), Points(height)));
        if scale_changed {
            self.scale_changed_in(&self.root, scale);
        }
        self.invalidate();
    }

    /// Notifies views in `root`'s tree that their window's display scale
    /// changed (`WM_DPICHANGED`, moving between monitors, or restoring after a
    /// DPI change) so images and canvas SVG bitmaps re-rasterize for `scale`.
    pub(crate) fn scale_changed_in(self: &Rc<Self>, root: &NshView, scale: f32) {
        let mut stack = vec![root.clone()];
        while let Some(view) = stack.pop() {
            let kind = view.state().kind;
            match kind {
                nsh_core::ViewKind::Image => crate::image::scale_changed(self, &view),
                nsh_core::ViewKind::Canvas => crate::canvas::scale_changed(self, &view, scale),
                _ => {}
            }
            stack.extend(view.child_views());
        }
    }

    /// Waits for the engine's layout of root `id` at `size` and applies what
    /// it sent meanwhile, so the frame `WM_SIZE` draws shows the window at its
    /// new size rather than growing around stale content. The one place the
    /// main thread waits for the engine: at most [`RESIZE_WAIT`], and an
    /// engine that misses it (JS busy) is not waited for again until it
    /// reports a resize done, so a busy app resizes as before.
    pub(crate) fn await_layout(self: &Rc<Self>, id: NodeId, size: Size<Points>) {
        if self.resize_late.get()
            || size.width.0 <= 0.0
            || size.height.0 <= 0.0
            || self.draining.get()
            || self.mounter.try_borrow_mut().is_err()
            || self.control.borrow().is_none()
        {
            return;
        }
        let Some(rx) = self.rx.borrow().clone() else {
            return;
        };
        self.as_the_drain(|| self.apply_until_resized(&rx, id, size));
        // Put off meanwhile: not run inside the resize that waits here.
        if self.window_requests.any() {
            self.wake();
        }
    }

    /// Applies what the engine sends until it laid root `id` out at `size`,
    /// for at most [`RESIZE_WAIT`] ([`Surface::await_layout`]).
    fn apply_until_resized(
        self: &Rc<Self>,
        rx: &Receiver<Message>,
        id: NodeId,
        size: Size<Points>,
    ) {
        let deadline = std::time::Instant::now() + RESIZE_WAIT;
        let mut applied = false;
        loop {
            let Ok(message) = rx.recv_deadline(deadline) else {
                self.resize_late.set(true);
                break;
            };
            let done = matches!(message, Message::Resized(i, s) if i == id && s == size);
            applied |= self.handle(message);
            if done {
                break;
            }
        }
        if applied {
            self.write_animations();
            self.ensure_ticking();
        }
    }

    /// Marks the entire main window damaged without scheduling a repaint (used
    /// when the current frame already returns `FrameResult::Retry`/`Failed`).
    pub(crate) fn invalidate_damage(&self) {
        self.damage.whole();
        self.whole_change.set(crate::view::next_change_stamp());
    }

    /// Marks the main window damaged and requests a repaint, without touching
    /// secondary app windows.
    pub(crate) fn invalidate_main(&self) {
        self.invalidate_damage();
        self.request_paint();
    }

    /// Device loss on another window: the main window is drawn whole, and
    /// asked to paint again only while it has retry budget left.
    pub(crate) fn invalidate_after_device_lost(&self) {
        self.invalidate_damage();
        if !retry_exhausted(&self.retry_count) {
            self.request_paint_keep_budget();
        }
    }

    /// Asks for the whole window to be drawn again (once, however often
    /// asked before it is).
    pub(crate) fn invalidate(&self) {
        self.invalidate_main();
        crate::app_window::invalidate_all(self);
    }

    /// The change stamp of the last request to draw the whole window
    /// ([`Surface::invalidate`]). What such a request redraws may have
    /// changed without a view saying so (the theme, say): a shader's
    /// picture of its children taken before it is taken again.
    pub(crate) fn whole_change(&self) -> u64 {
        self.whole_change.get()
    }

    /// RichEdit invalidates its hidden input before the engine has committed
    /// the visible text. Drawing that input alone can use the only available
    /// swap-chain slot. Scope the hint to this synchronous edit, including
    /// RichEdit's reentrant invalidations.
    pub(crate) fn typing_in_sink(&self, sink: &NshView, edit: impl FnOnce()) {
        struct Restore<'a>(&'a Cell<Option<usize>>, Option<usize>);
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                self.0.set(self.1);
            }
        }
        let slot = &self.typing_sink;
        let _restore = Restore(slot, slot.replace(Some(sink.ptr_id())));
        edit();
    }

    /// Asks for `view` and its subtree to be drawn again: where it was
    /// drawn and where it draws now ([`Surface::take_damage`]).
    pub(crate) fn invalidate_view(&self, view: &NshView) {
        self.damage.view(view);
        if self.typing_sink.get() == Some(view.ptr_id())
            && !self.invalid.get()
            && !self.painting.get()
            && view.is_queued_in(ROOT_ID)
        {
            // Leave the damage queued. Any other view can schedule a paint
            // immediately, normally the editor's document batch. Bound the
            // wait even when that batch never comes. A consumed or detached
            // sink must not trigger a second paint.
            let key = self.key;
            let sink = view.downgrade();
            if crate::input::after_ms(10, move || {
                if let Some(surface) = Surface::by_key(key)
                    && let Some(view) = sink.upgrade()
                    && view.is_queued_in(ROOT_ID)
                {
                    surface.request_paint();
                }
            }) {
                return;
            }
        }
        self.request_paint();
    }

    /// Asks for `rect` of `view` (in its own coordinates) to be drawn again:
    /// a canvas whose animated values changed paints only there.
    pub(crate) fn invalidate_view_rect(&self, view: &NshView, rect: Bounds<Points>) {
        self.damage.view_rect(view, rect);
        self.request_paint();
    }

    /// Asks for `area` of the window (DIPs) to be drawn again: what is
    /// drawn there besides the views (the caption buttons).
    pub(crate) fn invalidate_area(&self, area: crate::view::WindowRect) {
        self.damage.area(area);
        self.request_paint();
    }

    /// Records the previously painted rectangle of a detached subtree in the
    /// main window and schedules a repaint.
    fn invalidate_detached_rect(&self, rect: crate::view::WindowRect) {
        self.damage.invalidate_detached_rect(rect);
        self.request_paint();
    }

    fn request_paint(&self) {
        if let Some(wake) = &*self.terminal_wake.borrow() {
            wake();
        }
        if self.painting.get() {
            self.repaint.set(true);
            return;
        }
        if !self.paintable() {
            return;
        }
        refill_retry_budget(&self.retry_count, &self.retry_armed);
        self.request_paint_keep_budget();
    }

    fn request_paint_keep_budget(&self) {
        if self.painting.get() {
            self.repaint.set(true);
            return;
        }
        if !self.paintable() {
            return;
        }
        if !self.invalid.replace(true) {
            if self.portal.get().is_some() {
                // Message-only windows never receive WM_PAINT.
                self.post_paint();
            } else {
                crate::window::invalidate(self.hwnd());
            }
        }
    }

    fn post_paint(&self) {
        // SAFETY: the surface owns this dispatcher on the UI thread.
        if let Err(err) = unsafe {
            windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(self.hwnd()),
                crate::window::WM_NSH_PAINT,
                Default::default(),
                Default::default(),
            )
        } {
            self.invalid.set(false);
            log::error!("cannot request paint: {err}");
        }
    }

    /// Drops the main window's swap chain and detaches composition surfaces
    /// while the window is hidden or minimized. Defers transactionally when a
    /// frame currently owns the swap chain so visuals are never detached while
    /// a retained swap chain remains live.
    pub(crate) fn release_surface(&self) {
        if self.painting.get() {
            self.pending_release.set(true);
            return;
        }
        let Ok(mut swap) = self.swap.try_borrow_mut() else {
            self.pending_release.set(true);
            return;
        };
        swap.take();
        drop(swap);
        // `base` and `composition` are the same tree while nested: release
        // its surfaces once.
        let base = self.base.borrow().clone();
        let composition = self.composition();
        if let Some(base) = &base {
            base.release_surfaces();
        }
        if let Some(c) = composition.as_ref()
            && base.as_ref().is_none_or(|b| !Rc::ptr_eq(b, c))
        {
            c.release_surfaces();
        }
        cancel_retry(self.hwnd(), &self.retry_count, &self.retry_armed);
        crate::render::clear_surface_motion_caches(self.key());
        self.damage.whole();
        self.invalid.set(false);
        self.repaint.set(false);
        // Trees nested in this surface's composition release with it,
        // however their own windows hear of the hide.
        for child in self.nested_children() {
            child.release_surface();
        }
        // Notify composed items (native components, web views) last, after the
        // window's own surfaces, flags, and nested trees are torn down, so a
        // re-entrant show from `placed(None)` cannot have its new surfaces
        // detached behind it.
        self.composed_placed(composition.as_deref(), Vec::new(), &[]);
    }

    /// Whether any window of this surface is currently shown and composited
    /// (or running under automated tests).
    pub(crate) fn composing(&self) -> bool {
        self.testing() || crate::system::is_shown(self)
    }

    /// Whether any window of this surface is visible and not minimized.
    pub(crate) fn has_paintable_window(&self) -> bool {
        self.paintable() || crate::app_window::any_paintable(self)
    }

    /// Whether this surface or any of its app windows is mid-frame.
    pub(crate) fn is_painting(&self) -> bool {
        self.painting.get() || crate::app_window::any_painting(self)
    }

    /// Reacts to a window hiding, minimizing, showing, or restoring: drops
    /// hidden/minimized swap chains, pauses or resumes the frame ticker and
    /// caret blink timer, and trims thread-local Direct2D/DXGI resources once
    /// no window on this thread is paintable or mid-frame.
    pub(crate) fn visibility_changed(self: &Rc<Self>) {
        let paintable = self.paintable();
        // Treat an actively borrowed/painting swap as resident so a hide
        // arriving mid-frame still queues `pending_release` instead of leaking
        // the swap chain once the frame exits.
        let may_have_swap = self.painting.get()
            || self.retry_armed.get()
            || self.swap.try_borrow().map_or(true, |s| s.is_some());
        let has_composed = self.composed.try_borrow().is_ok_and(|c| !c.is_empty());
        if !paintable
            && (may_have_swap
                || has_composed
                || (self.portal.get().is_some() && self.invalid.get()))
        {
            self.release_surface();
        } else if paintable && !may_have_swap {
            self.request_paint();
        }
        crate::app_window::sync_visibility(self);
        for plugin in crate::native::plugins(self) {
            if let Some(child) = plugin.child() {
                child.visibility_changed();
            }
        }
        crate::text_input::update_blink();
        // Re-evaluate hidden shaders whenever visibility, uncloak, session, or
        // display state changes — a shell-uncloaked window still holds its
        // swap chain and may receive no `WM_PAINT` from DWM.
        if !self.is_painting() {
            crate::shader::reveal();
            crate::gpu_view::reveal();
        }
        if self.composing() {
            self.ensure_ticking();
        } else {
            if let Some(t) = &*self.ticker.borrow() {
                t.pause();
            }
            self.keep_deadline();
        }
        let (any_paintable, any_painting) = SURFACES.with(|s| {
            let mut paintable = false;
            let mut painting = false;
            for surface in s.borrow().values().filter_map(Weak::upgrade) {
                paintable |= surface.has_paintable_window();
                painting |= surface.is_painting();
            }
            (paintable, painting)
        });
        if !any_paintable && !any_painting {
            crate::gfx::trim();
        }
    }

    /// The root view the input being handled is in.
    pub(crate) fn input_root(&self) -> NshView {
        self.input_root
            .borrow()
            .clone()
            .unwrap_or_else(|| self.root.clone())
    }

    /// True when the main window has pending damage waiting for a paint.
    #[cfg(test)]
    pub(crate) fn has_damage(&self) -> bool {
        self.damage.has_pending()
    }

    /// Paints and dispatches messages until `done`, for up to 5 seconds;
    /// returns whether it came. A frame is put off while the compositor
    /// still holds the one before it, for some tens of milliseconds, so a
    /// fixed number of paints in a row may draw nothing.
    #[cfg(test)]
    pub(crate) fn paint_until(self: &Rc<Self>, mut done: impl FnMut() -> bool) -> bool {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
        };

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            self.paint();
            let mut msg = MSG::default();
            // SAFETY: dispatching messages taken from this thread's queue.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            if done() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// What changed since the last frame, in the window's DIPs: where the
    /// changed views were painted and where they draw now. `None`: the
    /// whole window (asked for, or a change whose area is not known).
    pub(crate) fn take_damage(&self) -> Option<Vec<crate::view::WindowRect>> {
        self.damage.take_for(&self.root)
    }

    /// Fires when [`RETRY_TIMER`] elapses on the main window.
    pub(crate) fn retry_timer_fired(self: &Rc<Self>) {
        let hwnd = self.hwnd();
        if !hwnd.is_invalid() {
            // SAFETY: one-shot retry timer on this live window.
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::KillTimer(Some(hwnd), RETRY_TIMER)
            };
        }
        self.retry_armed.set(false);
        if self.paintable() {
            self.paint();
        } else {
            self.retry_count.set(0);
            self.invalid.set(false);
        }
    }

    /// Draws the window (`WM_PAINT`).
    pub(crate) fn paint(self: &Rc<Self>) {
        if self.painting.get() {
            self.repaint.set(true);
            return;
        }
        struct PaintingGuard<'a>(&'a Cell<bool>);
        impl Drop for PaintingGuard<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        self.invalid.set(false);
        disarm_retry(self.hwnd(), &self.retry_armed);
        let result = {
            self.painting.set(true);
            let _guard = PaintingGuard(&self.painting);
            let mut result = crate::render::frame(self);
            // Lifted overlays that changed with the rest of the tree: their
            // popup windows draw them (each deferred on its own).
            if result != crate::render::FrameResult::Retry
                && crate::popup::paint(self, Some(self.hwnd()))
            {
                result = crate::render::FrameResult::Retry;
            }
            result
        };
        let hwnd = self.hwnd();
        if self.pending_release.replace(false) && !self.paintable() {
            self.release_surface();
            self.visibility_changed();
            return;
        }
        match result {
            crate::render::FrameResult::Done => {
                cancel_retry(hwnd, &self.retry_count, &self.retry_armed);
                if self.repaint.replace(false) && self.paintable() {
                    // What changed while the frame was drawn (a text field's text
                    // services laying out as they draw) is drawn by the next one.
                    self.invalid.set(true);
                    self.post_paint();
                }
            }
            crate::render::FrameResult::Deferred => {
                cancel_retry(hwnd, &self.retry_count, &self.retry_armed);
                if self.paintable() && self.swap.borrow().is_some() {
                    self.invalid.set(true);
                }
            }
            crate::render::FrameResult::Retry => {
                if self.paintable()
                    && !schedule_retry(hwnd, &self.retry_count, &self.retry_armed, &self.invalid)
                {
                    log::warn!("swap-chain retry budget exhausted for main window");
                    self.repaint.set(false);
                }
            }
            crate::render::FrameResult::Failed => {
                cancel_retry(hwnd, &self.retry_count, &self.retry_armed);
                self.repaint.set(false);
            }
        }
    }

    /// Hosted items drawn by the frame just shown, with their window
    /// rectangles: tells them, and the ones no longer drawn. `redrawn`: the
    /// areas (pixels) a partial frame drew; items it did not reach outside
    /// them stay where they were.
    pub(crate) fn items_placed(
        &self,
        drawn: Vec<(Rc<dyn Hosted>, RECT)>,
        redrawn: Option<&[RECT]>,
    ) {
        items_placed(self.display_hwnd(), &self.placed, drawn, redrawn);
    }

    /// The window is see-through where the app draws nothing: it is shown
    /// by a composition of its own and is `transparent` or has a system
    /// backdrop now. A composed window without either (a development
    /// host's before its app's `window` options came, or after they
    /// dropped the backdrop) draws on its opaque background.
    pub(crate) fn transparent(&self) -> bool {
        self.portal.get().is_some()
            || self.base.borrow().is_some()
                && crate::window::shell(self.hwnd()).is_none_or(|shell| {
                    let attrs = shell.attrs();
                    attrs.transparent
                        || crate::shell::system_backdrop(attrs.backdrop)
                            != nsh_core::desktop::Backdrop::None
                })
    }

    /// The window's composition, if it has web views or composed components.
    pub(crate) fn composition(&self) -> Option<Rc<crate::compose::Composition>> {
        self.composition.borrow().upgrade()
    }

    /// The window's composition, made for a web view or a composed component
    /// if there is none.
    pub(crate) fn compose(&self) -> windows::core::Result<Rc<crate::compose::Composition>> {
        if let Some(c) = self.composition() {
            return Ok(c);
        }
        // A transparent window's own: its swap chain is already a visual.
        if let Some(c) = self.base.borrow().clone() {
            *self.composition.borrow_mut() = Rc::downgrade(&c);
            self.composition_restored.set(false);
            return Ok(c);
        }
        let hwnd = self.hwnd();
        if hwnd.is_invalid() {
            return Err(windows::core::Error::from_hresult(
                windows::Win32::Foundation::E_HANDLE,
            ));
        }
        let c = crate::compose::Composition::new(hwnd)?;
        *self.composition.borrow_mut() = Rc::downgrade(&c);
        self.composition_restored.set(false);
        Ok(c)
    }

    /// A hosted item closed: if none in the root window needs a
    /// composition anymore and `composition` was installed by
    /// [`Surface::compose`] for one (not restored by a transplant),
    /// release it, so the window draws partial frames again instead of
    /// whole ones for the rest of its life.
    pub(crate) fn note_host_closed(&self) {
        if !self.composition_restored.get() && !crate::native::has_composed_hosts(self) {
            // A window with a `base` keeps its tree after the release:
            // draw whole once, so the next frame takes the arranged
            // layers out of it (see `composed_placed`'s base fallback).
            // Arranging them out here instead would commit the empty
            // tree before that frame redraws, blanking them for a frame.
            if self.composition().is_some() && self.base.borrow().is_some() {
                self.invalidate_main();
            }
            *self.composition.borrow_mut() = Default::default();
        }
    }

    /// The one predicate both transplant directions restore by.
    fn needs_composition(&self) -> bool {
        self.composition().is_some() || crate::native::has_composed_hosts(self)
    }

    pub(crate) fn embedded_in(&self) -> Option<(Weak<Surface>, NodeId)> {
        self.embedded_in.borrow().clone()
    }

    /// The surfaces nested in this surface's composition
    /// ([`Surface::embed_under`]): their trees hang on this surface's
    /// composition device, so its device loss and surface release reach
    /// them too.
    pub(crate) fn nested_children(&self) -> Vec<Rc<Surface>> {
        let mut list = self.nested.borrow_mut();
        list.retain(|weak| weak.upgrade().is_some());
        list.iter()
            .filter_map(|weak| weak.upgrade())
            .filter(|child| child.is_embedded())
            .collect()
    }

    /// The device this surface draws on was lost while it is nested in
    /// a host surface: its nested composition's swap chains are on the
    /// lost device, and its own windows' likewise.
    pub(crate) fn note_nested_device_lost(self: &Rc<Self>) {
        crate::navigation::device_lost(self);
        if let Ok(mut swap) = self.swap.try_borrow_mut() {
            *swap = None;
        }
        if let Some(base) = self.base.borrow().clone() {
            base.device_lost();
        }
        crate::popup::device_lost(self);
        crate::render::clear_surface_motion_caches(self.key());
        self.invalidate_after_device_lost();
        crate::app_window::device_lost(self, None);
        for child in self.nested_children() {
            child.note_nested_device_lost();
        }
    }

    /// Whether `screen` (screen coordinates) is covered for this
    /// surface's view in its host surface, so this surface's window
    /// lets the pointer pass (`WM_NCHITTEST`'s `HTTRANSPARENT`).
    /// `false` also when the host or its view cannot be found: the
    /// pointer then stays here.
    pub(crate) fn embedded_covered(&self, screen: POINT) -> bool {
        let Some((host, id)) = self
            .embedded_in()
            .and_then(|(host, id)| host.upgrade().map(|host| (host, id)))
        else {
            return false;
        };
        let Some(view) = host.view(id) else {
            return false;
        };
        let owner = crate::app_window::hwnd_showing(&host, &view);
        if owner.is_invalid() {
            return false;
        }
        let mut at = screen;
        // SAFETY: a plain call on a live window (`owner` checked).
        let _ = unsafe { ScreenToClient(owner, &mut at) };
        let scale = crate::window::dpi(owner) as f32 / 96.0;
        let window = crate::app_window::window_of(&host, &view);
        let root = if window == ROOT_ID {
            Some(host.root.clone())
        } else {
            crate::app_window::root_view(&host, window)
        };
        root.is_some_and(|root| {
            crate::input::is_covered(&root, &view, at.x as f32 / scale, at.y as f32 / scale)
        })
    }

    /// Whether this surface's tree is nested in a host surface's
    /// composition ([`Surface::embed_under`]). `embedded_in` is set by
    /// the same transition that installs the nested composition, with
    /// no call between the two assignments.
    pub(crate) fn is_embedded(&self) -> bool {
        self.embedded_in.borrow().is_some()
    }

    /// Shows this surface in `host`'s composition, under `portal`: its
    /// tree is detached from its own window and nested under the panel
    /// portal, its hosted items are rebound to the nested composition
    /// ([`crate::native::composition_rebound`]), and it draws again into
    /// the nested tree. Its window stays for input alone. On the
    /// surface's UI thread, not while it paints: a failure leaves the
    /// current tree untouched and draws nothing.
    pub(crate) fn embed_under(
        self: &Rc<Self>,
        host_surface: &Rc<Surface>,
        view: NodeId,
        host: &Rc<crate::compose::Composition>,
        portal: &crate::compose::Portal,
    ) -> Result<(), EmbedRefusal> {
        // One host view per embedded surface, rechecked here: two views
        // mounting the same child in one batch both pass registration.
        if let Some((current, current_view)) = self.embedded_in()
            && let Some(current) = current.upgrade()
            && !(current_view == view && Rc::ptr_eq(&current, host_surface))
        {
            return Err(EmbedRefusal::HeldByOther);
        }
        // One host chain per surface: nesting under a surface that is
        // itself nested in this one would cycle the release recursion.
        let mut chain = Some(host_surface.clone());
        while let Some(current) = chain {
            if current.key() == self.key() {
                return Err(EmbedRefusal::Cycle);
            }
            chain = current.embedded_in().and_then(|(h, _)| h.upgrade());
        }
        // Only a surface made composition-shown can nest: a plain Win32
        // parent's child keeps its HWND swap chain (the recognition in
        // `window::embedded_surface` already filters it; refused here
        // too so the invariant holds at this seam itself).
        if !self.own_composition.get() {
            return Err(EmbedRefusal::Failed(windows::core::Error::from_hresult(
                windows::Win32::Foundation::E_INVALIDARG,
            )));
        }
        if self.painting.get() {
            return Err(EmbedRefusal::Busy);
        }
        let nested = crate::compose::Composition::new_nested(host, portal.target())?;
        let had = self.needs_composition();
        if !self.transplant(
            Some(nested.clone()),
            Some((Rc::downgrade(host_surface), view)),
            had,
        ) {
            nested.detach();
            return Err(EmbedRefusal::Busy);
        }
        self.had_composition.set(had);
        crate::native::composition_rebound(self, &nested);
        self.paint();
        Ok(())
    }

    /// Undoes [`Surface::embed_under`]: the tree goes back onto this
    /// surface's own window and its own composition (only a surface
    /// made composition-shown can be nested), its hosted items are
    /// rebound, and it draws again there. `false` while a frame owns
    /// the surface, or when its own composition cannot be made: the
    /// nested tree stays (logged), so no caller proceeds as if detached.
    pub(crate) fn leave_embedded(self: &Rc<Self>) -> bool {
        if !self.is_embedded() {
            *self.embedded_in.borrow_mut() = None;
            self.had_composition.set(false);
            return true;
        }
        // Its own composition becomes the base again.
        let own = match crate::compose::Composition::new(self.hwnd()) {
            Ok(c) => c,
            Err(err) => {
                log::warn!("surface: cannot leave the host composition: {err}");
                return false;
            }
        };
        // Only a surface that had a composition before embedding (or
        // has root-window hosted items needing one now) gets one back:
        // setting it unconditionally would force whole frames on a
        // surface that drew partial ones.
        let install = self.had_composition.get() || self.needs_composition();
        if !self.transplant(Some(own.clone()), None, install) {
            log::warn!("surface: cannot leave the host composition while painting");
            return false;
        }
        self.had_composition.set(false);
        crate::native::composition_rebound(self, &own);
        self.paint();
        true
    }

    /// Takes this surface's tree out of its host composition without
    /// drawing there or on its own window and without making a new
    /// composition: its next frame chooses again (its own composition
    /// when it was made composition-shown is remade by the next bind or
    /// left to the HWND swap chain while unbound). For
    /// [`crate::native`]'s window closing path, where the window is
    /// about to be hidden or destroyed and a frame drawn into the dying
    /// host would only flash.
    pub(crate) fn detach_embedded(self: &Rc<Self>) {
        if !self.is_embedded() {
            *self.embedded_in.borrow_mut() = None;
            self.had_composition.set(false);
            return;
        }
        if !self.transplant(None, None, false) {
            log::warn!("surface: cannot detach from the host composition while painting");
        } else {
            self.had_composition.set(false);
        }
    }

    /// Registers `host` as waiting for this surface to let go: the next
    /// transplant of this surface wakes it ([`Surface::invalidate`],
    /// all its windows), so its bind is retried without polling.
    pub(crate) fn note_host_waiting(&self, host: &Rc<Surface>) {
        let mut waiting = self.waiting_hosts.borrow_mut();
        waiting.retain(|weak| weak.upgrade().is_some());
        if !waiting
            .iter()
            .any(|weak| weak.upgrade().is_some_and(|s| Rc::ptr_eq(&s, host)))
        {
            waiting.push(Rc::downgrade(host));
        }
    }

    /// Swaps the composition this surface's tree hangs on (`next` is the
    /// base: the nested composition while embedded, this window's own
    /// or `None` otherwise), releasing its swap chains and detaching
    /// the old tree first. `restore_composition` also installs `next`
    /// as the surface's composition (`composition()`), which every
    /// frame with one draws whole: callers pass it only when the
    /// surface had a composition before embedding or has hosted items
    /// needing one now. `false` while a frame owns the surface or its
    /// swap chain is borrowed: nothing is detached or released, and
    /// the caller keeps the current tree (logged there).
    fn transplant(
        self: &Rc<Self>,
        next: Option<Rc<crate::compose::Composition>>,
        embedded: Option<(Weak<Surface>, NodeId)>,
        restore_composition: bool,
    ) -> bool {
        debug_assert!(
            !restore_composition || next.is_some(),
            "a restored composition needs the base it installs"
        );
        if self.painting.get() || self.swap.try_borrow_mut().is_err() {
            return false;
        }
        self.release_surface();
        if let Some(old) = self.base.borrow_mut().take() {
            old.detach();
        }
        *self.composition.borrow_mut() = Default::default();
        *self.base.borrow_mut() = next.clone();
        // Pinned against release only when no hosted item needs it
        // right now: restored for one, it releases with that item.
        self.composition_restored
            .set(restore_composition && next.is_some() && !crate::native::has_composed_hosts(self));
        if restore_composition && let Some(next) = &next {
            *self.composition.borrow_mut() = Rc::downgrade(next);
        }
        let previous = self.embedded_in.borrow_mut().take();
        *self.embedded_in.borrow_mut() = embedded.clone();
        if let Some((prev_host, _)) = &previous
            && let Some(prev_host) = prev_host.upgrade()
        {
            prev_host
                .nested
                .borrow_mut()
                .retain(|weak| weak.upgrade().is_none_or(|s| s.key() != self.key()));
            // A view waiting to take this surface over nests at its next
            // frame: ask its host (all its windows) to draw one. A
            // re-nest under the same host draws one anyway.
            let re_nested_here = matches!(&embedded, Some((new_host, _))
                if new_host
                    .upgrade()
                    .is_some_and(|h| Rc::ptr_eq(&h, &prev_host)));
            if !re_nested_here {
                prev_host.invalidate();
            }
        }
        for waiting in std::mem::take(&mut *self.waiting_hosts.borrow_mut()) {
            if let Some(host) = waiting.upgrade() {
                host.invalidate();
            }
        }
        if let Some((host, _)) = &embedded
            && let Some(host) = host.upgrade()
        {
            let mut list = host.nested.borrow_mut();
            if !list
                .iter()
                .any(|weak| weak.upgrade().is_some_and(|s| Rc::ptr_eq(&s, self)))
            {
                list.push(Rc::downgrade(self));
            }
        }
        true
    }

    /// The composed items the frame just shown drew, where they go, and
    /// the layers it drew (how many items are below each): tells them, and
    /// the ones no longer drawn, and stacks them.
    pub(crate) fn composed_placed(
        &self,
        composition: Option<&crate::compose::Composition>,
        composed: Vec<crate::render::Composed>,
        layers: &[usize],
    ) {
        // Released (`note_host_closed`): fall back to the kept `base`
        // tree so this frame's arrange takes its leftover layers out,
        // in the same commit as the frame that redraws without them.
        let base = self.base.borrow().clone();
        let composition = composition.or(base.as_deref());
        composed_placed(
            self.display_hwnd(),
            &self.composed,
            composition,
            composed,
            layers,
        );
    }

    /// Applies what the engine sent (`WM_NSH_WAKE`).
    ///
    /// Not inside a drain or a batch being applied: a call made there may
    /// pump the thread's messages (a COM call to another process, a shell
    /// handler) and dispatch the wake-up here, with the mounter borrowed
    /// and the batches before it not all applied. The queue then waits:
    /// the next wake-up comes when the engine sends more, and the drain
    /// under way (this one, or [`Surface::await_layout`]'s) drains it again
    /// when it is done.
    pub(crate) fn drain(self: &Rc<Self>) {
        if self.draining.get() || self.mounter.try_borrow_mut().is_err() {
            self.drain_deferred.set(true);
            self.pending.borrow().store(false, Ordering::Release);
            return;
        }
        self.as_the_drain(|| self.drain_queued());
        crate::app_window::run_requests(self);
    }

    /// Whether what the engine sent is being applied
    /// ([`Surface::as_the_drain`]).
    pub(crate) fn is_draining(&self) -> bool {
        self.draining.get()
    }

    /// Runs `f`, which applies what the engine sent, as the queue's one
    /// drain: a wake-up that comes meanwhile waits ([`Surface::drain`]),
    /// and is asked for again after it, or the batches sent after the ones
    /// `f` took wait for the engine's next message.
    fn as_the_drain(&self, f: impl FnOnce()) {
        self.draining.set(true);
        f();
        self.collect_shader_renderer();
        self.draining.set(false);
        if self.drain_deferred.take() {
            self.wake();
        }
    }

    fn drain_queued(self: &Rc<Self>) {
        let started = self
            .fps
            .borrow()
            .as_ref()
            .map(|_| std::time::Instant::now());
        self.pending.borrow().store(false, Ordering::Release);
        let messages: Vec<Message> = match &*self.rx.borrow() {
            Some(rx) => rx.try_iter().collect(),
            None => return,
        };
        let mut applied = false;
        for message in messages {
            applied |= self.handle(message);
        }
        if applied {
            self.write_animations();
        }
        self.ensure_ticking();
        if let (Some(started), Some(fps)) = (started, self.fps()) {
            fps.drained(started.elapsed(), applied);
        }
    }

    /// Asks the message loop to drain the queue ([`Surface::drain`]), as
    /// the engine's sink does.
    fn wake(&self) {
        if !self.pending.borrow().swap(true, Ordering::AcqRel) {
            crate::window::wake(self.hwnd.load(Ordering::Acquire));
        }
    }

    /// Handles what the engine sent; true when it applied a batch.
    fn handle(self: &Rc<Self>, message: Message) -> bool {
        match message {
            Message::Batch(batch, scale) => {
                self.app_font_scale.set(scale);
                self.apply(&batch);
                return true;
            }
            Message::Error(message, load) => {
                log::error!("{message}");
                #[cfg(feature = "dev")]
                if let Some(model) = &*self.test_model.borrow() {
                    model.error(message.to_string());
                }
                if let Some(f) = &*self.on_error.borrow() {
                    f(&message);
                }
                if load && let Some(f) = &*self.on_load_failed.borrow() {
                    f(&message);
                }
            }
            Message::Frame => {
                self.js_frame.set(true);
                self.uncap();
            }
            Message::HotUpdateFailed => {
                if let Some(f) = &*self.on_hot_update_failed.borrow() {
                    f();
                }
            }
            Message::Resized(..) => {
                if self.resize_late.replace(false) {
                    self.invalidate();
                }
            }
            Message::Handled(events) => {
                self.events_handled.set(events);
                crate::text_input::engine_caught_up(self);
            }
            // A module's main-thread function: this surface is current
            // while it runs (`crate::element_bounds`, `crate::presenting_window`).
            Message::Run(task) => crate::presenting::run_for(Rc::downgrade(self), || task.run()),
        }
        false
    }

    pub(crate) fn apply(self: &Rc<Self>, batch: &MountBatch) {
        let now = self.clock();
        let was_suppressed = self.anim.borrow().animating() && !self.anim_wants_frames();
        let has_anim_ops = batch
            .items
            .iter()
            .any(|item| matches!(item, MountItem::Animation(_)));
        if has_anim_ops {
            self.uncap();
        }
        if was_suppressed && has_anim_ops {
            self.anim.borrow_mut().tick(now);
        }
        crate::access::prepare(batch);
        // The toasts', the badge's and SMTC's COM / WinRT calls to the shell
        // may pump the thread's messages (a tick, a deadline's timer, which
        // write the animated values): they run once the batch is applied, the
        // mounter free.
        let mut notifications = Vec::new();
        let mut media_sessions = Vec::new();
        self.mounter.borrow_mut().begin_batch();
        for item in &batch.items {
            self.anim.borrow_mut().apply(item);
            if let MountItem::Command {
                command: Command::Notification(command),
                ..
            } = item
            {
                notifications.push(command);
                continue;
            }
            if let MountItem::Command {
                command: Command::MediaSession(command),
                ..
            } = item
            {
                media_sessions.push(command);
                continue;
            }
            if !matches!(
                item,
                MountItem::Animation(_) | MountItem::AnimationBindings { .. }
            ) {
                // A window command can paint before the batch ends (sizing
                // a window sends `WM_SIZE`, where it draws at once; showing
                // one can paint it): the views take the animated values set
                // so far first, or one entering with a motion is drawn as
                // its style is, then at the motion's start, and flashes.
                if matches!(
                    item,
                    MountItem::Command {
                        command: Command::Desktop(_),
                        ..
                    }
                ) {
                    self.mounter.borrow_mut().flush_unparents();
                    self.anim.borrow_mut().write(&self.mounter.borrow());
                }
                self.mounter.borrow_mut().apply(self, item);
            }
        }
        self.mounter.borrow_mut().end_batch(self);
        self.anim.borrow().invalidate_visibility();
        if was_suppressed && self.anim_wants_frames() {
            self.anim.borrow_mut().mark_bound_dirty();
            if !has_anim_ops {
                self.anim.borrow_mut().tick(now);
            }
        }
        #[cfg(feature = "dev")]
        if let Some(model) = &*self.test_model.borrow() {
            model.apply(batch);
        }
        crate::access::batch_applied(self);
        crate::input::batch_applied(self);
        crate::box_none::batch_applied(self);
        for command in notifications {
            crate::notifications::command(self, command);
        }
        for command in media_sessions {
            crate::media_session::command(self, command);
        }
    }

    /// Writes the animated values to the views and reports finished
    /// animations.
    pub(crate) fn write_animations(&self) {
        let (geom_changed, finished, mut moved, repick) = {
            let mut anim = self.anim.borrow_mut();
            let geom_changed = anim.write(&self.mounter.borrow());
            let mut moved = Vec::new();
            anim.write_components(
                |id| crate::native::has_component(self, id) || crate::gpu_view::has(self, id),
                |id, name, value| moved.push((id, std::sync::Arc::<str>::from(name), value)),
            );
            let finished = std::mem::take(&mut anim.finished);
            let instant = anim.take_instant_moved();
            let driver = !finished.is_empty() && anim.take_moved();
            (geom_changed, finished, moved, instant || driver)
        };
        if geom_changed {
            crate::selectable_view::invalidate_cache(self.key());
        }
        // Shader views whose uniforms moved start rendering now that the
        // graph is not borrowed.
        crate::shader::start_pending();
        // GPU views' renderers take theirs on the render thread.
        crate::gpu_view::animated(self, &mut moved);
        // No surface state borrowed while the app's components run.
        crate::native::component_animated(self, moved);
        crate::scroll::pin_animated_sticky(self);
        if geom_changed {
            // An animated transform moves the scroll views in it within the
            // views clipping them.
            crate::scroll::pin_all_bars(self);
        }
        if repick {
            crate::input::content_moved(self, None);
        }
        if !finished.is_empty() {
            if !self.anim.borrow().animating() {
                crate::render::drop_anim_motion_caches(self.key());
            }
            self.control(|c| c.animations_finished(finished));
        }
    }

    /// Calls `f` on every frame (with the frame's time) until it is done
    /// ([`Next`]): transitions, scroll glides, navigation; the first time
    /// by now even while no frames are ticked.
    pub(crate) fn on_frame(self: &Rc<Self>, f: impl FnMut(&Rc<Surface>, f64) -> Next + 'static) {
        let now = self.clock();
        self.on_frame_at(Some(now), f);
    }

    /// Calls `f` on every frame with an explicit initial deadline (`None` for
    /// drawing-only clients, `Some(at)` for finite runs that must still finish
    /// while hidden).
    pub(crate) fn on_frame_at(
        self: &Rc<Self>,
        deadline: Option<f64>,
        f: impl FnMut(&Rc<Surface>, f64) -> Next + 'static,
    ) {
        self.frame_clients
            .borrow_mut()
            .push((Box::new(f), deadline));
        self.uncap();
        self.ensure_ticking();
    }

    /// Records a finite deadline `at` (seconds) added between frames to an
    /// already-ticking client, uncapping the ticker and arming
    /// [`Self::keep_deadline`].
    pub(crate) fn note_frame_deadline(self: &Rc<Self>, at: f64) {
        let next = match self.pending_deadline.get() {
            Some(cur) => cur.min(at),
            None => at,
        };
        self.pending_deadline.set(Some(next));
        self.uncap();
        self.ensure_ticking();
    }

    /// Converts an [`Instant`](std::time::Instant) into this surface's clock
    /// seconds since startup.
    pub(crate) fn clock_at(&self, instant: std::time::Instant) -> f64 {
        instant.saturating_duration_since(self.epoch).as_secs_f64()
    }

    /// Calls `f` on every frame while it returns true, for what only draws
    /// (a shader, a fade, a video's frames): nothing it does comes due
    /// without frames ([`Next::Frame`]).
    pub(crate) fn on_draw_frame(
        self: &Rc<Self>,
        mut f: impl FnMut(&Rc<Surface>, f64) -> bool + 'static,
    ) {
        self.on_frame(move |surface, now| f(surface, now).into());
    }

    /// Whether a native animation runs: the graph's (not one looping
    /// forever, which no test step waits for), the platform's own
    /// (transitions, scroll glides: a frame client with a finite
    /// [`Next::At`] deadline, not drawing-only [`Next::Frame`] work), or a
    /// GPU view or non-animating/compiling shader waiting for its picture.
    #[cfg(any(feature = "dev", test))]
    pub(crate) fn animating(&self) -> bool {
        self.anim.borrow().finishing()
            || self.pending_deadline.get().is_some()
            || self
                .frame_clients
                .borrow()
                .iter()
                .any(|(_, at)| at.is_some())
            || crate::gpu_view::picture_due(self)
            || crate::shader::picture_due(self, &self.root)
            || crate::app_window::roots(self)
                .iter()
                .any(|root| crate::shader::picture_due(self, root))
    }

    /// Keeps the model the agent's steps see of the app
    /// ([`nsh_testing::agent::Model`]): every batch applied and every error
    /// go to it from now on. `testing`: a test drives the app (`nsh test
    /// --target`, [`Surface::testing`]); otherwise `nsh test --attach` may
    /// drive it as it runs.
    #[cfg(feature = "dev")]
    pub(crate) fn set_test_model(
        &self,
        model: Option<std::sync::Arc<nsh_testing::agent::Model>>,
        testing: bool,
    ) {
        self.testing.set(testing && model.is_some());
        *self.test_model.borrow_mut() = model;
    }

    /// Whether mounted view `id` is effectively visible in the live tree.
    /// The walk happens only when animation frame demand is recomputed;
    /// borrow-blocked trees stay conservatively visible.
    fn view_visible(&self, id: NodeId) -> bool {
        let Ok(mounter) = self.mounter.try_borrow() else {
            return true;
        };
        let Some(found) = mounter.views.try_get(id) else {
            return true;
        };
        let Some(mut cur) = found else {
            return false;
        };
        for _ in 0..256 {
            {
                let state = cur.state();
                if state.style.hidden {
                    return false;
                }
                if state.props.beyond_root && state.props.overlay_anchor.is_some() {
                    return true;
                }
            }
            if cur.id() == ROOT_ID || crate::app_window::is_window(self, cur.id()) {
                return true;
            }
            let Some(parent) = cur.parent_view() else {
                return false;
            };
            cur = parent;
        }
        false
    }

    /// Frame demand of the animation graph, using the live mounter tree
    /// only when the epoch-keyed cache misses.
    fn anim_wants_frames(&self) -> bool {
        let Ok(anim) = self.anim.try_borrow() else {
            return true;
        };
        if !anim.animating() {
            return false;
        }
        if let Some(cached) = anim.cached_wants_frames() {
            return cached;
        }
        anim.wants_frames(|id| self.view_visible(id))
    }

    pub(crate) fn wants_frames(&self) -> bool {
        self.fps.borrow().is_some()
            || self.js_frame.get()
            || self.anim_wants_frames()
            || !self.frame_clients.borrow().is_empty()
    }

    /// A new animation or frame client gets the next display frame.
    pub(crate) fn uncap(&self) {
        if let Some(t) = &*self.ticker.borrow() {
            t.uncap();
        }
    }

    /// Called once by each surviving keyframe-only client.
    pub(crate) fn cap_frame(&self, hz: f32) {
        let (n, highest) = self.capped_frames.get();
        self.capped_frames.set((n + 1, highest.max(hz)));
    }

    /// Fold the graph's request with those of the frame clients. Scroll,
    /// transitions, JS frame requests and the FPS monitor all run full speed.
    fn frame_rate(&self) -> Option<f32> {
        let (capped, highest) = self.capped_frames.get();
        if self.js_frame.get()
            || self.fps.borrow().is_some()
            || self.frame_clients.borrow().len() != capped
        {
            return None;
        }
        let clients = (capped > 0).then_some(highest);
        if !self.anim_wants_frames() {
            return clients;
        }
        let graph = self.anim.borrow().frame_rate();
        match clients {
            Some(_) => nsh_core::animation::highest_frame_rate(graph, clients),
            None => graph,
        }
    }

    /// Runs the frame ticker while animations run or JS wants a frame and at
    /// least one window is on screen, and always keeps finite deadlines
    /// ([`Surface::keep_deadline`]).
    pub(crate) fn ensure_ticking(self: &Rc<Self>) {
        if !self.wants_frames() {
            if self.anim.borrow().animating() {
                self.keep_deadline();
            }
            if let Some(t) = &*self.ticker.borrow() {
                t.pause();
            }
            return;
        }
        self.keep_deadline();
        if !self.composing() {
            if let Some(t) = &*self.ticker.borrow() {
                t.pause();
            }
            return;
        }
        let mut ticker = self.ticker.borrow_mut();
        match &*ticker {
            Some(t) => t.resume(),
            None => *ticker = crate::window::Ticker::start(self.hwnd()),
        }
    }

    /// True when at least one registered frame client carries a finite
    /// [`Next::At`] deadline (for tests verifying scheduler registration).
    #[cfg(test)]
    pub(crate) fn has_frame_deadline_for_test(&self) -> bool {
        self.deadline(self.clock()).is_some()
    }

    /// Steps all registered frame clients at a deterministic timestamp `now`
    /// (seconds), for unit tests verifying transitions without sleeping.
    #[cfg(test)]
    pub(crate) fn step_frame_clients_at(self: &Rc<Self>, now: f64) {
        self.now.set(now);
        self.step_frame_clients(now);
    }

    /// Applies `batch` directly on the main thread, for unit tests.
    #[cfg(test)]
    pub(crate) fn apply_for_test(self: &Rc<Self>, batch: &MountBatch) {
        self.apply(batch);
    }

    /// When the next thing that changes the app's state comes due without
    /// a frame: an animation of the graph or a frame client ending. `None`
    /// when only drawing is left: an animation looping forever, a JS frame
    /// request. Batches never wait for a frame here: [`Surface::drain`]
    /// applies them as they arrive.
    fn deadline(&self, now: f64) -> Option<f64> {
        let clients = self
            .frame_clients
            .borrow()
            .iter()
            .filter_map(|(_, at)| *at)
            .reduce(f64::min);
        [
            self.anim.borrow().deadline(now),
            clients,
            self.pending_deadline.get(),
        ]
        .into_iter()
        .flatten()
        .reduce(f64::min)
    }

    /// Whether `nsh test --target windows` drives the app.
    pub(crate) fn testing(&self) -> bool {
        #[cfg(feature = "dev")]
        return self.testing.get();
        #[cfg(not(feature = "dev"))]
        false
    }

    /// Makes what comes due happen on time while no frames are ticked: the
    /// ticker posts none while nothing composes (`DwmFlush` fails in a
    /// locked or remote session), and animations must still end (a
    /// transition detaches its views when it does, a modal reports its
    /// dismissal, an animation its end to JS). A one-shot thread timer
    /// waits for the next deadline ([`Surface::deadline`]) and a little
    /// more ([`LATE`]); if no frame ran since it came due, it runs one,
    /// which steps everything to its time, ends what ended and gives the
    /// next deadline. While the compositor paces frames, they always come
    /// first and the timer does nothing: frames are the ticker's only.
    /// Nothing is scheduled for what only draws (a spinner, a JS frame
    /// request), so a session without composition and an endless animation
    /// does no work.
    fn keep_deadline(self: &Rc<Self>) {
        let now = self.clock();
        // A test's app runs as on screen whatever the session shows (a
        // locked one composes nothing): what wants a frame gets one a frame
        // later when the ticker gives none, drawing too (a JS frame
        // request, a list binding its rows over frames).
        let testing = self.testing() && self.wants_frames();
        let deadline = if testing {
            Some(now)
        } else {
            self.deadline(now)
        };
        let Some(at) = deadline else {
            return;
        };
        // One timer at a time: the one waiting for an earlier deadline
        // schedules the next when it fires.
        if self.keeper.get().is_some_and(|pending| pending <= at) {
            return;
        }
        self.keeper.set(Some(at));
        let key = self.key;
        let late = if testing { TEST_FRAME } else { LATE };
        let ms = ((at + late - now).max(0.0) * 1000.0).ceil() as u64;
        crate::input::after_ms(ms, move || {
            let Some(surface) = Surface::by_key(key) else {
                return;
            };
            // An earlier deadline took its place and schedules on.
            if surface.keeper.get() != Some(at) {
                return;
            }
            surface.keeper.set(None);
            if surface.now.get() < at
                && (!testing || surface.ticker.borrow().as_ref().is_none_or(|t| t.due()))
            {
                surface.frame(false);
                // Nothing composes, so no tick of the ticker's would pause
                // it: this frame does when it leaves nothing to do.
                if !surface.wants_frames()
                    && let Some(t) = &*surface.ticker.borrow()
                {
                    t.pause();
                }
            }
            surface.keep_deadline();
        });
    }

    /// One frame of the ticker (`WM_NSH_TICK`).
    pub(crate) fn tick(self: &Rc<Self>) {
        self.frame(true);
        if let Some(t) = &*self.ticker.borrow() {
            if self.wants_frames() && self.composing() {
                t.ticked(self.frame_rate().map(|hz| {
                    let now = self.clock();
                    (hz, self.deadline(now).map(|at| at - now))
                }));
            } else {
                t.pause();
            }
        }
    }

    /// One frame at the clock's time: the ticker's (`drawn`), or one a
    /// deadline ran without a tick ([`Surface::keep_deadline`]), which keeps
    /// the real time ([`nsh_core::animation::Animator::tick_frame`]).
    fn frame(self: &Rc<Self>, drawn: bool) {
        // Not while a batch is applied: a call it makes that pumps the
        // thread's messages may dispatch a tick or a deadline's timer here,
        // and writing the animated values borrows the mounter the batch
        // holds. The frame is skipped: the tick still counts as handled
        // ([`Surface::tick`]), so the ticker posts the next one, and the
        // deadline's timer is set again.
        if self.mounter.try_borrow_mut().is_err() {
            return;
        }
        let started = self
            .fps
            .borrow()
            .as_ref()
            .map(|_| std::time::Instant::now());
        let moved = self.anim.borrow().animating()
            || self.js_frame.get()
            || !self.frame_clients.borrow().is_empty();
        let now = self.clock();
        self.now.set(now);
        self.drawn.set(drawn);
        if self.anim.borrow().animating() {
            if drawn {
                self.anim.borrow_mut().tick_frame(now);
            } else {
                self.anim.borrow_mut().tick(now);
            }
            self.write_animations();
        }
        if self.js_frame.replace(false) {
            self.control(|c| c.frame());
        }
        self.capped_frames.set((0, 0.0));
        self.step_frame_clients(now);
        if let (Some(started), Some(fps)) = (started, self.fps()) {
            fps.ticked(started.elapsed(), moved);
            if fps.refresh_due() {
                self.invalidate_fps_panel(fps.shown.get());
            }
        }
    }

    /// Runs every frame client once at `now`, keeping the ones not done.
    fn step_frame_clients(self: &Rc<Self>, now: f64) {
        self.pending_deadline.set(None);
        let mut clients = std::mem::take(&mut *self.frame_clients.borrow_mut());
        // Before the ones done are dropped: a transition's last frame moves
        // views too.
        let stepped = !clients.is_empty();
        clients.retain_mut(|(f, deadline)| {
            *deadline = match f(self, now) {
                Next::Done => return false,
                Next::Frame => None,
                Next::At(at) => Some(at),
            };
            true
        });
        // Clients added while running stay after the ones kept.
        let mut added = std::mem::take(&mut *self.frame_clients.borrow_mut());
        clients.append(&mut added);
        *self.frame_clients.borrow_mut() = clients;
        if stepped {
            // Navigation and layout transitions move views by their shift
            // and frame, and scroll glides move nested scroll views: the
            // bars follow where those ended this frame.
            crate::scroll::pin_all_bars(self);
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        crate::text_input::disposed(self.key);
        let key = self.key;
        crate::network::unwatch(key);
        crate::render::clear_surface_motion_caches(key);
        crate::canvas::cancel_offscreen(key);
        crate::text::clear_selected_for(key);
        crate::selectable_view::clear_for(key);
        let empty = SURFACES
            .try_with(|s| {
                let mut s = s.borrow_mut();
                s.remove(&key);
                s.retain(|_, w| w.strong_count() > 0);
                s.is_empty()
            })
            .unwrap_or(false);
        if empty {
            crate::gfx::release_thread_resources();
        }
    }
}

#[cfg(test)]
mod activation_tests {
    use super::*;

    #[test]
    fn foreground_observer_follows_activation_and_deactivation() {
        let surface = Surface::new(Default::default());
        let (send, receive) = std::sync::mpsc::channel();
        *surface.on_activation.borrow_mut() =
            Some(Box::new(move |active| send.send(active).unwrap()));
        surface.activation_changed(false);
        surface.activation_changed(true);
        surface.activation_changed(true);
        surface.activation_changed(false);
        assert_eq!(receive.try_iter().collect::<Vec<_>>(), vec![true, false]);
    }
}

/// Hosted items a window's frame drew, with their window rectangles
/// (`placed`: what its last frame drew): tells them, and the ones no longer
/// drawn ([`Surface::items_placed`]; each window of the app's own keeps
/// its own list).
pub(crate) fn items_placed(
    owner: HWND,
    placed: &RefCell<Vec<(Rc<dyn Hosted>, RECT)>>,
    drawn: Vec<(Rc<dyn Hosted>, RECT)>,
    redrawn: Option<&[RECT]>,
) {
    let (removed, fresh) = {
        let mut placed = placed.borrow_mut();
        let mut fresh: Vec<(Rc<dyn Hosted>, RECT)> = Vec::with_capacity(drawn.len());
        for (item, rect) in drawn {
            // A partial frame draws its areas one by one.
            if !fresh.iter().any(|(i, _)| Rc::ptr_eq(i, &item)) {
                fresh.push((item, rect));
            }
        }
        let mut next = fresh.clone();
        let mut removed: Vec<Rc<dyn Hosted>> = Vec::new();
        for (old, rect) in placed.iter() {
            if fresh.iter().any(|(item, _)| Rc::ptr_eq(item, old)) {
                continue;
            }
            let untouched =
                redrawn.is_some_and(|areas| !areas.iter().any(|a| crate::render::overlap(a, rect)));
            if untouched {
                next.push((old.clone(), *rect));
            } else {
                removed.push(old.clone());
            }
        }
        *placed = next;
        (removed, fresh)
    };
    // Untouched retained entries are not replayed so stale rectangles cannot
    // affect items moved to another window.
    for old in &removed {
        old.placed_in(owner, None);
    }
    for (item, rect) in &fresh {
        item.placed_in(owner, Some(*rect));
    }
}

/// The composed items a window's frame drew (`last`: what its last frame
/// drew), where they go, and its layers: tells them, and the ones no
/// longer drawn, and stacks them in `composition`
/// ([`Surface::composed_placed`]).
pub(crate) fn composed_placed(
    owner: HWND,
    last: &RefCell<Vec<Rc<dyn Hosted>>>,
    composition: Option<&crate::compose::Composition>,
    composed: Vec<crate::render::Composed>,
    layers: &[usize],
) {
    let old = std::mem::replace(
        &mut *last.borrow_mut(),
        composed.iter().map(|c| c.item.clone()).collect(),
    );
    if old.is_empty() && composed.is_empty() {
        return;
    }
    for item in &old {
        if !composed.iter().any(|c| Rc::ptr_eq(&c.item, item)) {
            item.compose_at_in(owner, None, &[]);
        }
    }
    let mut visuals = Vec::with_capacity(composed.len());
    for c in &composed {
        let accepted = c.item.compose_at_in(owner, Some(&c.at), &c.clips);
        visuals.push(accepted.then(|| c.item.visual()).flatten());
    }
    if let Some(composition) = composition {
        composition.arrange(&visuals, layers);
    }
}

/// What changed in a window since its last frame: the main window's
/// ([`Surface::take_damage`]) or a window of the app's own's
/// ([`crate::app_window`]).
pub(crate) struct Damage {
    /// Owning window root id, used to scope `NshView::queued_in` per root so
    /// cross-window moves never suppress destination repaints.
    root_id: NodeId,
    /// The next frame draws the whole window.
    full: Cell<bool>,
    /// Views that changed ([`Damage::view`]).
    dirty: RefCell<Vec<NshView>>,
    /// Node pointer identities already in `dirty` for O(1) deduplication across
    /// same-root remove+reinsert before a paint.
    dirty_ptrs: RefCell<rustc_hash::FxHashSet<usize>>,
    /// Parts of views that changed, in the view's own coordinates
    /// ([`Damage::view_rect`]): a canvas's animated values, drawn again
    /// only there.
    partial: RefCell<Vec<(NshView, Bounds<Points>)>>,
    /// Areas of the window (DIPs) that changed besides its views
    /// ([`Damage::area`]).
    areas: RefCell<Vec<crate::view::WindowRect>>,
}

impl Damage {
    /// Starts dirty whole (for the window's first frame).
    pub(crate) fn new_full(root_id: NodeId) -> Self {
        Self {
            root_id,
            full: Cell::new(true),
            dirty: RefCell::default(),
            dirty_ptrs: RefCell::default(),
            partial: RefCell::default(),
            areas: RefCell::default(),
        }
    }

    /// The whole window changed.
    pub(crate) fn whole(&self) {
        self.full.set(true);
        let dirty = std::mem::take(&mut *self.dirty.borrow_mut());
        self.dirty_ptrs.borrow_mut().clear();
        for view in &dirty {
            if view.queued_in() == Some(self.root_id) {
                view.set_queued_in(None);
            }
        }
        self.partial.borrow_mut().clear();
        self.areas.borrow_mut().clear();
    }

    /// `view` and its subtree changed: where it was drawn and where it
    /// draws now. Deduplicated per root in O(1) so repeated invalidations
    /// (including same-root remove+reinsert) before a paint never grow the
    /// queue unboundedly.
    pub(crate) fn view(&self, view: &NshView) {
        // An overlay shown beyond its root view is its popup's to draw
        // ([`crate::popup`]): the window it is in has nothing there to draw
        // again, unless it drew it before it went there (its area clears).
        if !self.full.get()
            && !view.is_queued_in(self.root_id)
            && !(view.in_popup() && view.painted_subtree().is_none())
        {
            view.set_queued_in(Some(self.root_id));
            if self.dirty_ptrs.borrow_mut().insert(view.ptr_id()) {
                self.dirty.borrow_mut().push(view.clone());
            }
        }
    }

    /// `rect` of `view` (in its own coordinates) changed.
    pub(crate) fn view_rect(&self, view: &NshView, rect: Bounds<Points>) {
        // A whole redraw of the view already on its way covers it.
        if !self.full.get() && !view.is_queued_in(self.root_id) && !view.in_popup() {
            self.partial.borrow_mut().push((view.clone(), rect));
        }
    }

    /// `area` of the window (DIPs) changed.
    pub(crate) fn area(&self, area: crate::view::WindowRect) {
        if !self.full.get() {
            self.areas.borrow_mut().push(area);
        }
    }

    /// Records the previously painted rectangle (in window DIPs) of a detached
    /// subtree so a subsequent insert and paint in another window cannot
    /// overwrite it before this window redraws.
    pub(crate) fn invalidate_detached_rect(&self, rect: crate::view::WindowRect) {
        self.area(rect);
    }

    /// True when any whole-window, view, view-rect, or area damage is queued.
    #[cfg(test)]
    pub(crate) fn has_pending(&self) -> bool {
        self.full.get()
            || !self.dirty.borrow().is_empty()
            || !self.partial.borrow().is_empty()
            || !self.areas.borrow().is_empty()
    }

    /// What changed, in the window's DIPs: where the changed views were
    /// painted and where they draw now. `None`: the whole window (asked
    /// for, or a change whose area is not known). Falls back to a full redraw
    /// when `root` itself has a non-identity transform or non-zero origin/shift
    /// because `to_root()` maps into root-local coordinates.
    pub(crate) fn take_for(&self, root: &NshView) -> Option<Vec<crate::view::WindowRect>> {
        let dirty = std::mem::take(&mut *self.dirty.borrow_mut());
        self.dirty_ptrs.borrow_mut().clear();
        let partial = std::mem::take(&mut *self.partial.borrow_mut());
        let areas = std::mem::take(&mut *self.areas.borrow_mut());
        for view in &dirty {
            if view.queued_in() == Some(self.root_id) {
                view.set_queued_in(None);
            }
        }
        if self.full.replace(false) {
            return None;
        }
        {
            let rs = root.state();
            if rs.frame.origin != Default::default()
                || rs.shift != (0.0, 0.0)
                || rs.transform().is_some()
            {
                return None;
            }
        }
        let mut rects = areas;
        rects.reserve(dirty.len() * 2 + partial.len());
        for view in &dirty {
            // If `view` left this root (e.g., moved to another window root B
            // which may already have painted and overwritten `view.painted`),
            // its old bounds in this window were already snapshotted at detach
            // time; check ancestry by `Rc::ptr_eq` without borrowing B's root
            // state so draining A never panics if B's root state is borrowed.
            if !view.is_under(root) {
                continue;
            }
            if let Some(old) = view.painted_subtree() {
                rects.push(old);
            }
            let Some(world) = view.to_root() else {
                // Out of the tree: only where it was.
                continue;
            };
            if !world.is_affine() {
                return None;
            }
            // Hosted items may draw outside their rectangles.
            rects.push(
                crate::render::drawn_area(view)
                    .map(|area| crate::compose::map_bounds(&world.to_3x2(), &area))?,
            );
        }
        // What changed in part of a view: where that part is now (a view
        // that moved is in `dirty` whole, which covers it).
        for (view, rect) in &partial {
            if !view.is_under(root) {
                continue;
            }
            let Some(world) = view.to_root() else {
                continue;
            };
            if !world.is_affine() {
                return None;
            }
            let area = crate::render::rect_f(
                rect.origin.x.0,
                rect.origin.y.0,
                rect.size.width.0,
                rect.size.height.0,
            );
            rects.push(crate::compose::map_bounds(&world.to_3x2(), &area));
        }
        // Asked to draw with nothing changed (the system's `WM_PAINT`).
        (!rects.is_empty()).then_some(rects)
    }
}

#[cfg(test)]
mod damage_tests {
    use super::*;
    use crate::view::WindowRect;

    fn rect(left: f32, top: f32, right: f32, bottom: f32) -> WindowRect {
        WindowRect {
            left,
            top,
            right,
            bottom,
        }
    }

    fn root() -> NshView {
        NshView::new(ROOT_ID, nsh_core::ViewKind::View)
    }

    #[test]
    fn the_first_frame_is_whole() {
        let root = root();
        let damage = Damage::new_full(ROOT_ID);
        assert!(damage.take_for(&root).is_none());
    }

    #[test]
    fn an_area_alone_is_drawn() {
        let root = root();
        let damage = Damage::new_full(ROOT_ID);
        let _ = damage.take_for(&root);
        let area = rect(300.0, 0.0, 438.0, 32.0);
        damage.area(area);
        let rects = damage.take_for(&root).expect("the area");
        assert_eq!(rects.len(), 1);
        assert_eq!(
            (rects[0].left, rects[0].top, rects[0].right, rects[0].bottom),
            (300.0, 0.0, 438.0, 32.0)
        );
        // Taken: nothing changed since.
        assert!(
            damage.take_for(&root).is_none(),
            "asked with nothing changed: whole"
        );
    }

    #[test]
    fn a_whole_redraw_covers_the_areas() {
        let root = root();
        let damage = Damage::new_full(ROOT_ID);
        let _ = damage.take_for(&root);
        damage.area(rect(0.0, 0.0, 10.0, 10.0));
        damage.whole();
        damage.area(rect(20.0, 0.0, 30.0, 10.0));
        assert!(damage.take_for(&root).is_none());
        damage.area(rect(0.0, 0.0, 10.0, 10.0));
        assert_eq!(damage.take_for(&root).map(|r| r.len()), Some(1));
    }

    #[test]
    fn a_view_out_of_any_tree_adds_nothing() {
        let root = root();
        let damage = Damage::new_full(ROOT_ID);
        let _ = damage.take_for(&root);
        let view = NshView::new(42, nsh_core::ViewKind::View);
        damage.view(&view);
        assert!(view.is_queued_in(ROOT_ID));
        damage.area(rect(0.0, 0.0, 5.0, 5.0));
        assert_eq!(damage.take_for(&root).map(|r| r.len()), Some(1));
        assert!(!view.is_queued_in(ROOT_ID), "taken off the list");
    }
}

/// How long ago, in milliseconds, a message posted at tick `time` was
/// when the tick count reads `ticks`: their distance across a wrap of the
/// 32-bit count, and never in the future (a message's time is taken
/// before it is handled; a tick read in between is the only way back).
fn message_age(ticks: u32, time: u32) -> f64 {
    f64::from((ticks.wrapping_sub(time) as i32).max(0))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use nsh_core::Cursor;
    use windows::Win32::{
        Foundation::{LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Gdi::ClientToScreen,
        UI::{
            Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture},
            WindowsAndMessaging::*,
        },
    };

    use super::*;

    #[test]
    fn capped_frames_yield_to_faster_animations_and_other_clients() {
        use nsh_core::{
            KeyframeAnimation, Keyframes, ViewKind, ViewStyle,
            animation::{AnimationOp, AnimationProp, Driver, Easing},
        };

        let surface = Surface::new(Environment::default());
        let timing = |frame_rate| {
            MountItem::Animation(AnimationOp::Start {
                node: 2,
                driver: Driver::Timing {
                    to: 1.0,
                    duration_ms: 1000.0,
                    easing: Easing::Linear,
                    delay_ms: 0.0,
                    frame_rate,
                },
                animation: 2,
            })
        };
        surface.apply(&MountBatch {
            items: vec![
                MountItem::Animation(AnimationOp::CreateValue {
                    node: 2,
                    value: 0.0,
                }),
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::AnimationBindings {
                    id: 2,
                    bindings: vec![(AnimationProp::Opacity, 2)],
                },
                timing(Some(10.0)),
            ],
        });
        surface.frame(true);
        assert_eq!(surface.frame_rate(), Some(10.0));
        let view = surface.mounter.borrow().views.get(2).unwrap();
        view.state_mut().style.animation =
            Some(KeyframeAnimation::new(Keyframes::Spin).frame_rate(24.0));
        crate::transition::style_changed(&surface, &view, &ViewStyle::default());
        surface.frame(true);
        assert_eq!(surface.frame_rate(), Some(24.0));
        surface.js_frame.set(true);
        assert_eq!(surface.frame_rate(), None);
        surface.frame(true);
        assert_eq!(surface.frame_rate(), Some(24.0));
        surface.on_draw_frame(|_, _| false);
        assert_eq!(surface.frame_rate(), None);
        surface.frame(true);
        assert_eq!(surface.frame_rate(), Some(24.0));
        surface.anim.borrow_mut().apply(&timing(Some(60.0)));
        assert_eq!(surface.frame_rate(), Some(60.0));
        surface.anim.borrow_mut().apply(&timing(None));
        assert_eq!(surface.frame_rate(), None);
    }

    #[test]
    fn a_js_frame_request_does_not_wait_for_a_slow_ticker() {
        let surface = Surface::new(Environment::default());
        let window = TestWindow(
            crate::window::create(&surface, "NSH frame request", (320, 240), None, false).unwrap(),
        );
        let ticker = crate::window::Ticker::start(window.0).unwrap();
        ticker.pause();
        // Keep the thread parked. Only the main thread's schedule matters.
        ticker.ticked(Some((0.1, None)));
        assert!(!ticker.due());
        *surface.ticker.borrow_mut() = Some(ticker);
        surface.handle(Message::Frame);
        assert!(surface.ticker.borrow().as_ref().unwrap().due());
    }

    #[test]
    fn a_message_age_counts_across_the_tick_wrap() {
        assert_eq!(message_age(1_000, 990), 10.0);
        // The tick count started over after 49.7 days.
        assert_eq!(message_age(5, u32::MAX - 4), 10.0);
        // A message stamped a tick after the count was read is not weeks old.
        assert_eq!(message_age(1_000, 1_002), 0.0);
    }

    /// Only an app that did not start ([`nsh_engine::AppErrorKind::Load`])
    /// runs the load-failure handler: an exception in a callback leaves the
    /// app running.
    #[test]
    fn only_a_load_error_runs_the_load_failure_handler() {
        let surface = Surface::new(Environment::default());
        let failed = Rc::new(RefCell::new(Vec::<String>::new()));
        let seen = failed.clone();
        surface.set_load_failed(Box::new(move |message| {
            seen.borrow_mut().push(message.to_owned())
        }));
        surface.handle(Message::Error("in a callback".into(), false));
        assert!(failed.borrow().is_empty());
        surface.handle(Message::Error(
            "Could not find export 'clone' in module 'nsh:rt'".into(),
            true,
        ));
        assert_eq!(
            *failed.borrow(),
            ["Could not find export 'clone' in module 'nsh:rt'"]
        );
        surface.stop();
    }

    /// A key message's time lands on the clock the touches use
    /// (`Surface::clock`), back by its age.
    #[test]
    fn a_key_message_is_timed_on_the_touches_clock() {
        use windows::Win32::System::SystemInformation::GetTickCount;
        let surface = Surface::new(Environment::default());
        let before = surface.clock() * 1000.0;
        // SAFETY: a plain query.
        let posted = unsafe { GetTickCount() }.wrapping_sub(500);
        let at = surface.event_time(Some(posted));
        let after = surface.clock() * 1000.0;
        // The tick count moves by its resolution (about 16 ms).
        assert!(
            at >= before - 500.0 - 20.0 && at <= after - 500.0 + 20.0,
            "{before} {at} {after}"
        );
        // A key made by the backend is timed now.
        let now = surface.event_time(None);
        assert!(now >= after && now <= surface.clock() * 1000.0);
        // A key posted before it is not timed before it.
        assert_eq!(surface.event_time(Some(posted)), now);
    }

    /// Dispatches what this thread's queue holds, as a modal loop does
    /// (`ShellExecuteW`'s, a COM call's to another process).
    fn pump() {
        let mut msg = MSG::default();
        // SAFETY: dispatching messages taken from this thread's queue.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    fn cursor_batch(surface: &Surface, cursor: Cursor) -> MountBatch {
        let mut style = surface.root.state().style.clone();
        style.cursor = cursor;
        MountBatch {
            items: vec![MountItem::ViewStyle { id: ROOT_ID, style }],
        }
    }

    /// The test's window, destroyed when the test ends.
    struct TestWindow(HWND);

    impl Drop for TestWindow {
        fn drop(&mut self) {
            // SAFETY: the test's own window.
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }

    #[test]
    fn mounting_a_navigation_shader_opens_the_device_and_wakes_an_idle_window() {
        let surface = Surface::new(Environment::default());
        let _window = TestWindow(
            crate::window::create(&surface, "NSH shader device", (160, 120), None, false).unwrap(),
        );
        pump();
        let shader = nsh_core::shader::Shader::compile(
            "fn shade(uv: vec2f) -> vec4f { return sample_to(uv); }",
        )
        .unwrap();
        let layer = nsh_core::shader::ShaderLayer::new(shader, &[], &mut Vec::new());
        let transition = nsh_core::NavShader::new(Arc::new(layer), Duration::from_secs(1));
        surface.pending.borrow().store(true, Ordering::Release);
        crate::navigation::nav_shader(&surface, 2, Some(transition));
        assert!(matches!(
            *surface.shader_device.borrow(),
            ShaderDevice::Opening { .. }
        ));
        assert!(!surface.wants_frames(), "opening alone needs no ticker");
        assert!(pump_until(Duration::from_secs(30), || {
            matches!(*surface.shader_device.borrow(), ShaderDevice::Open(_))
        }));
        assert!(surface.pending.borrow().load(Ordering::Acquire));
        assert!(!surface.wants_frames());
    }

    #[test]
    fn a_sent_shader_wake_returns_to_the_loop_before_installing() {
        let surface = Surface::new(Environment::default());
        let window = TestWindow(
            crate::window::create(&surface, "NSH shader wake", (160, 120), None, false).unwrap(),
        );
        pump();
        let (tx, result) = crossbeam_channel::bounded(1);
        tx.send(None).unwrap();
        *surface.shader_device.borrow_mut() = ShaderDevice::Opening {
            result,
            published: Arc::new(AtomicBool::new(true)),
        };
        let hwnd = window.0.0 as isize;
        std::thread::spawn(move || {
            // SAFETY: the quota fallback's pointer-free notification, from another thread.
            unsafe {
                SendNotifyMessageW(
                    HWND(hwnd as *mut _),
                    crate::window::WM_NSH_SHADER_READY,
                    WPARAM(1),
                    LPARAM(0),
                )
            }
            .unwrap();
        })
        .join()
        .unwrap();
        // SAFETY: dispatch sent messages, without retrieving the deferred timer.
        unsafe {
            let _ = PeekMessageW(&mut MSG::default(), None, WM_NULL, WM_NULL, PM_NOREMOVE);
        }
        assert!(matches!(
            *surface.shader_device.borrow(),
            ShaderDevice::Opening { .. }
        ));
        assert!(pump_until(Duration::from_secs(2), || {
            matches!(*surface.shader_device.borrow(), ShaderDevice::Open(None))
        }));
    }

    #[test]
    fn stopping_or_dropping_a_surface_discards_its_outstanding_open() {
        let opening = |surface: &Surface| {
            let (tx, result) = crossbeam_channel::bounded(1);
            let published = Arc::new(AtomicBool::new(false));
            *surface.shader_device.borrow_mut() = ShaderDevice::Opening {
                result,
                published: published.clone(),
            };
            (tx, published)
        };
        let surface = Surface::new(Environment::default());
        let (stale, _) = opening(&surface);
        surface.stop();
        assert!(stale.send(None).is_err());
        let (current, published) = opening(&surface);
        current.send(None).unwrap();
        surface.drain();
        assert!(matches!(
            *surface.shader_device.borrow(),
            ShaderDevice::Opening { .. }
        ));
        published.store(true, Ordering::Release);
        surface.shader_ready();
        assert!(surface.shader_renderer().is_none());
        assert!(matches!(
            *surface.shader_device.borrow(),
            ShaderDevice::Open(None)
        ));

        let surface = Surface::new(Environment::default());
        let (stale, _) = opening(&surface);
        drop(surface);
        assert!(stale.send(None).is_err());

        let surface = Surface::new(Environment::default());
        let (busy, published) = opening(&surface);
        busy.send(None).unwrap();
        published.store(true, Ordering::Release);
        {
            let _borrowed = surface.root.state();
            surface.shader_ready();
            assert!(surface.shader_retry.get());
        }
        surface.stop();
        assert!(pump_until(Duration::from_secs(2), || !surface
            .shader_retry
            .get()));
        assert!(matches!(
            *surface.shader_device.borrow(),
            ShaderDevice::Unopened
        ));
    }

    #[test]
    fn a_published_shader_device_is_discarded_during_deferred_stop() {
        let surface = Surface::new(Environment::default());
        let (tx, result) = crossbeam_channel::bounded(1);
        tx.send(None).unwrap();
        *surface.shader_device.borrow_mut() = ShaderDevice::Opening {
            result,
            published: Arc::new(AtomicBool::new(true)),
        };
        {
            let _nav = surface.nav.borrow_mut();
            surface.stop();
            surface.drain();
            assert!(matches!(
                *surface.shader_device.borrow(),
                ShaderDevice::Opening { .. }
            ));
        }
        pump();
        assert!(matches!(
            *surface.shader_device.borrow(),
            ShaderDevice::Unopened
        ));
    }

    #[test]
    fn a_published_shader_device_waits_for_a_native_hit_to_unwind() {
        struct PumpHit {
            surface: Weak<Surface>,
            published: Arc<AtomicBool>,
            pending_in_hit: Rc<Cell<Option<bool>>>,
        }

        impl crate::NativeComponent for PumpHit {
            fn set_prop(&mut self, _: &str, _: Option<&nsh_core::JsonValue>) {}

            fn hit(&self, _: f32, _: f32, _: (f32, f32)) -> bool {
                let surface = self.surface.upgrade().unwrap();
                self.published.store(true, Ordering::Release);
                let hwnd = surface.hwnd();
                let wake = crate::window::WM_NSH_SHADER_READY;
                let mut message = MSG::default();
                // SAFETY: dispatch only the device wake of this test's window.
                unsafe {
                    if PostMessageW(Some(hwnd), wake, WPARAM(0), LPARAM(0)).is_ok()
                        && PeekMessageW(&mut message, Some(hwnd), wake, wake, PM_REMOVE).as_bool()
                    {
                        DispatchMessageW(&message);
                        surface.drain();
                        self.pending_in_hit.set(Some(matches!(
                            *surface.shader_device.borrow(),
                            ShaderDevice::Opening { .. }
                        )));
                    }
                }
                true
            }

            fn wheel(&mut self, _: &crate::native::Wheel) -> bool {
                true
            }
        }

        let surface = Surface::new(Environment::default());
        let window = TestWindow(
            crate::window::create(&surface, "NSH shader during hit", (160, 120), None, false)
                .unwrap(),
        );
        surface.start(EngineConfig::new(nsh_engine::App::Rust(
            nsh_core::element::Root::new::<Still>(|| ()),
        )));
        let _sink = surface.queue_for_test();
        let renderer = Renderer::new(PixelFormat::Bgra);
        let available = renderer.is_some();
        let (tx, result) = crossbeam_channel::bounded(1);
        tx.send(renderer).unwrap();
        let published = Arc::new(AtomicBool::new(false));
        *surface.shader_device.borrow_mut() = ShaderDevice::Opening {
            result,
            published: published.clone(),
        };
        let observed = Rc::new(Cell::new(None));
        let pending_in_hit = observed.clone();
        let weak = Rc::downgrade(&surface);
        surface.native.components().register(
            "test/pump-hit",
            Rc::new(move |_| {
                Box::new(PumpHit {
                    surface: weak.clone(),
                    published: published.clone(),
                    pending_in_hit: pending_in_hit.clone(),
                })
            }),
        );
        let source = nsh_core::shader::Shader::compile(
            "fn shade(uv: vec2f) -> vec4f { return sample_content(uv); }",
        )
        .unwrap();
        let layer = nsh_core::shader::ShaderLayer::new(source, &[], &mut Vec::new())
            .with_role(nsh_core::shader::ShaderRole::Effect);
        let frame = crate::geom::rect(0.0, 0.0, 80.0, 60.0);
        surface.apply(&MountBatch {
            items: vec![
                MountItem::Shader {
                    id: ROOT_ID,
                    layer: Some(Arc::new(layer)),
                },
                MountItem::Create {
                    id: 302,
                    kind: nsh_core::ViewKind::Native,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 302,
                    before: None,
                },
                MountItem::Frame { id: 302, frame },
                MountItem::Component {
                    id: 302,
                    name: "test/pump-hit".into(),
                },
            ],
        });
        let mut at = POINT { x: 4, y: 4 };
        // SAFETY: a wheel event addressed only to the hidden test window,
        // with a point inside its component. No focus or capture changes.
        unsafe {
            assert!(ClientToScreen(window.0, &mut at).as_bool());
            let point = u32::from(at.x as u16) | (u32::from(at.y as u16) << 16);
            SendMessageW(
                window.0,
                WM_MOUSEWHEEL,
                Some(WPARAM(120 << 16)),
                Some(LPARAM(point as isize)),
            );
        }
        assert_eq!(observed.get(), Some(true), "not installed inside hit");
        assert!(pump_until(Duration::from_secs(2), || {
            matches!(*surface.shader_device.borrow(), ShaderDevice::Open(_))
        }));
        assert_eq!(crate::shader::effect(&surface.root.state()), available);
    }

    /// A call a batch makes may pump the thread's messages: opening a link
    /// (`ShellExecuteW`) did, and the engine's wake-up dispatched there
    /// applied its next batch inside this one, the mounter borrowed
    /// ("RefCell already borrowed", which aborts in a window procedure).
    /// The wake-up waits; the engine's next one applies what was sent.
    #[test]
    fn a_wake_up_while_a_batch_is_applied_waits_for_it() {
        let surface = Surface::new(Environment::default());
        let _window = TestWindow(
            crate::window::create(&surface, "NSH drain re-entry", (320, 240), None, false).unwrap(),
        );
        pump();
        let sink = surface.queue_for_test();
        sink.submit(cursor_batch(&surface, Cursor::Crosshair));
        {
            // What `Surface::apply` holds while a command runs.
            let _applying = surface.mounter.borrow_mut();
            pump();
        }
        assert_ne!(
            surface.root.state().style.cursor,
            Cursor::Crosshair,
            "applied inside the batch"
        );
        sink.resized(Size::default());
        pump();
        assert_eq!(surface.root.state().style.cursor, Cursor::Crosshair);
    }

    /// What a drain runs (an error's handler, a function run on the main
    /// thread) may pump the thread's messages too: the batches sent
    /// meanwhile are applied after the ones the drain took, in order.
    #[test]
    fn a_wake_up_during_a_drain_keeps_the_batches_in_order() {
        let surface = Surface::new(Environment::default());
        let _window = TestWindow(
            crate::window::create(&surface, "NSH drain order", (320, 240), None, false).unwrap(),
        );
        pump();
        let sink = surface.queue_for_test();
        let late = Sink {
            hwnd: sink.hwnd.clone(),
            tx: sink.tx.clone(),
            pending: sink.pending.clone(),
            wake: sink.wake.clone(),
        };
        let later = Cell::new(Some(cursor_batch(&surface, Cursor::Pointer)));
        *surface.on_error.borrow_mut() = Some(Box::new(move |_| {
            if let Some(batch) = later.take() {
                late.submit(batch);
                pump();
            }
        }));
        sink.report_error("pumps the messages");
        sink.submit(cursor_batch(&surface, Cursor::Crosshair));
        pump();
        assert_eq!(
            surface.root.state().style.cursor,
            Cursor::Pointer,
            "the batch sent last is applied last"
        );
    }

    /// A toast's or the badge's COM call to the shell may pump the
    /// thread's messages: a tick dispatched there writes the animated
    /// values, which borrows the mounter. The notification commands run
    /// once the batch is applied, the mounter free.
    #[test]
    fn a_notification_runs_after_its_batch() {
        let surface = Surface::new(Environment::default());
        let window = TestWindow(
            crate::window::create(&surface, "NSH notification", (320, 240), None, false).unwrap(),
        );
        pump();
        let frames = Rc::new(Cell::new(0));
        let counted = frames.clone();
        surface.frame_clients.borrow_mut().push((
            Box::new(move |surface: &Rc<Surface>, _| {
                counted.set(counted.get() + 1);
                surface.write_animations();
                Next::Done
            }),
            None,
        ));
        let hwnd = window.0;
        let weak = Rc::downgrade(&surface);
        let free = Rc::new(Cell::new(None));
        let seen = free.clone();
        crate::notifications::ON_COMMAND.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                let Some(surface) = weak.upgrade() else {
                    return;
                };
                seen.set(Some(surface.mounter.try_borrow_mut().is_ok()));
                // As the shell's COM call may: a tick comes meanwhile.
                // SAFETY: posting to the test's own window.
                unsafe {
                    PostMessageW(Some(hwnd), crate::window::WM_NSH_TICK, WPARAM(0), LPARAM(0))
                }
                .unwrap();
                pump();
            }))
        });
        let mut items = cursor_batch(&surface, Cursor::Pointer).items;
        items.insert(
            0,
            MountItem::Command {
                id: ROOT_ID,
                command: Command::Notification(
                    nsh_core::notifications::NotificationCommand::Listen,
                ),
            },
        );
        surface.apply(&MountBatch { items });
        crate::notifications::ON_COMMAND.with(|hook| hook.borrow_mut().take());
        assert_eq!(free.get(), Some(true), "the mounter is free");
        assert_eq!(frames.get(), 1, "the tick ran");
        assert_eq!(surface.root.state().style.cursor, Cursor::Pointer);
    }

    /// While a resize waits for the engine's layout, a wake-up that comes
    /// (a batch's call pumped the messages) waits, and is asked for again
    /// after: else the batches sent after the layout stay queued until the
    /// engine sends again, which an idle app does not.
    #[test]
    fn a_wake_up_while_a_resize_waits_for_the_layout_comes_again() {
        let surface = Surface::new(Environment::default());
        let _window = TestWindow(
            crate::window::create(&surface, "NSH resize wake-up", (320, 240), None, false).unwrap(),
        );
        pump();
        let sink = surface.queue_for_test();
        let late = Sink {
            hwnd: sink.hwnd.clone(),
            tx: sink.tx.clone(),
            pending: sink.pending.clone(),
            wake: sink.wake.clone(),
        };
        let weak = Rc::downgrade(&surface);
        let later = Cell::new(Some(cursor_batch(&surface, Cursor::Pointer)));
        *surface.on_error.borrow_mut() = Some(Box::new(move |_| {
            let (Some(surface), Some(batch)) = (weak.upgrade(), later.take()) else {
                return;
            };
            late.submit(batch);
            // As a call a batch makes that pumps the messages.
            let _applying = surface.mounter.borrow_mut();
            pump();
        }));
        let size = Size::new(Points(400.0), Points(300.0));
        sink.report_error("pumps the messages");
        sink.resized(size);
        let rx = surface.rx.borrow().clone().unwrap();
        surface.as_the_drain(|| surface.apply_until_resized(&rx, ROOT_ID, size));
        assert!(!surface.resize_late.get(), "the layout came");
        pump();
        assert_eq!(
            surface.root.state().style.cursor,
            Cursor::Pointer,
            "the batch sent meanwhile is applied"
        );
    }

    /// A tick or a deadline's timer dispatched while a batch is applied (a
    /// call it makes pumped the thread's messages) skips its frame, which
    /// would borrow the mounter the batch holds; the tick counts as handled,
    /// so the ticker posts the next one.
    #[test]
    fn a_tick_while_a_batch_is_applied_skips_its_frame() {
        let surface = Surface::new(Environment::default());
        let window = TestWindow(
            crate::window::create(&surface, "NSH tick re-entry", (320, 240), None, false).unwrap(),
        );
        pump();
        let ticker = crate::window::Ticker::start(window.0).unwrap();
        // Paused, it posts nothing of its own; a tick is in the queue.
        ticker.pause();
        ticker.posted_for_test();
        *surface.ticker.borrow_mut() = Some(ticker);
        let frames = Rc::new(Cell::new(0));
        let counted = frames.clone();
        surface.frame_clients.borrow_mut().push((
            Box::new(move |surface: &Rc<Surface>, _| {
                counted.set(counted.get() + 1);
                surface.write_animations();
                Next::Done
            }),
            None,
        ));
        let tick = || {
            // SAFETY: posting to the test's own window.
            unsafe {
                PostMessageW(
                    Some(window.0),
                    crate::window::WM_NSH_TICK,
                    WPARAM(0),
                    LPARAM(0),
                )
            }
            .unwrap();
        };
        {
            let _applying = surface.mounter.borrow_mut();
            tick();
            pump();
            // The deadline's timer runs the same frame.
            surface.frame(false);
        }
        assert_eq!(frames.get(), 0, "a frame ran inside the batch");
        let pending = surface.ticker.borrow().as_ref().unwrap().pending_for_test();
        assert!(!pending, "the tick counts as handled");
        tick();
        pump();
        assert_eq!(frames.get(), 1);
    }

    /// A Rust root with nothing to send after its first frame.
    #[nsh_core::prelude::component]
    fn Still() -> impl nsh_core::prelude::IntoElement {
        nsh_core::prelude::view()
    }

    /// While a resize waits for the engine's layout (`await_layout`, an
    /// engine running), a wake-up a handler there pumps waits on the drain
    /// alone, the mounter free, and is asked for again after it: the
    /// batches stay in order and none waits for the engine's next message.
    #[test]
    fn a_wake_up_while_a_resize_awaits_the_layout_waits_for_it() {
        let surface = Surface::new(Environment::default());
        let _window = TestWindow(
            crate::window::create(&surface, "NSH await layout", (320, 240), None, false).unwrap(),
        );
        pump();
        surface.start(EngineConfig::new(nsh_engine::App::Rust(
            nsh_core::element::Root::new::<Still>(|| ()),
        )));
        // The test sends in the engine's place; the engine is there for
        // `await_layout`, which waits for none without one.
        let sink = surface.queue_for_test();
        let late = Sink {
            hwnd: sink.hwnd.clone(),
            tx: sink.tx.clone(),
            pending: sink.pending.clone(),
            wake: sink.wake.clone(),
        };
        let weak = Rc::downgrade(&surface);
        let later = Cell::new(Some(cursor_batch(&surface, Cursor::Pointer)));
        let free = Rc::new(Cell::new(None));
        let seen = free.clone();
        *surface.on_error.borrow_mut() = Some(Box::new(move |_| {
            let (Some(surface), Some(batch)) = (weak.upgrade(), later.take()) else {
                return;
            };
            seen.set(Some(surface.mounter.try_borrow_mut().is_ok()));
            late.submit(batch);
            pump();
        }));
        let size = Size::new(Points(400.0), Points(300.0));
        sink.report_error("pumps the messages");
        sink.resized(size);
        surface.await_layout(ROOT_ID, size);
        assert_eq!(free.get(), Some(true), "the mounter was free");
        assert!(!surface.resize_late.get(), "the layout came");
        assert_ne!(
            surface.root.state().style.cursor,
            Cursor::Pointer,
            "applied inside the wait"
        );
        pump();
        assert_eq!(surface.root.state().style.cursor, Cursor::Pointer);
    }

    /// With an empty client area the app keeps the size it had, and nothing
    /// is drawn meanwhile.
    #[test]
    fn an_empty_client_area_keeps_the_apps_size() {
        let surface = Surface::new(Default::default());
        surface.resized((800, 600), 2.0);
        let size = Size::new(Points(400.0), Points(300.0));
        assert_eq!(surface.environment.get().window, size);
        surface.resized((0, 0), 2.0);
        assert_eq!(surface.pixel_size(), (0, 0));
        assert_eq!(surface.environment.get().window, size);
        assert_eq!(surface.root.state().frame.size, size);
        surface.resized((1000, 600), 2.0);
        assert_eq!(surface.environment.get().window.width, Points(500.0));
    }

    // This test uses the desktop's actual cursor; ordinary crate tests open
    // no windows. Restore it even if an assertion fails.
    struct Desktop {
        hwnd: HWND,
        saved: CURSORINFO,
        timer: usize,
    }

    impl Desktop {
        fn tick(&self) {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                assert!(Instant::now() < deadline, "cursor test timer did not fire");
                let mut msg = MSG::default();
                // SAFETY: a local output message, removed from this thread's queue.
                if unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                    if msg.hwnd == self.hwnd
                        && msg.message == WM_TIMER
                        && msg.wParam.0 == self.timer
                    {
                        return;
                    }
                    // SAFETY: dispatching a message obtained from this thread's queue.
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }

    impl Drop for Desktop {
        fn drop(&mut self) {
            // SAFETY: this test owns the timer, capture and window; the saved cursor
            // and screen position came from GetCursorInfo before it ran.
            unsafe {
                if self.timer != 0 {
                    let _ = KillTimer(Some(self.hwnd), self.timer);
                }
                let _ = ReleaseCapture();
                let _ = DestroyWindow(self.hwnd);
                let _ = SetCursorPos(self.saved.ptScreenPos.x, self.saved.ptScreenPos.y);
                SetCursor(Some(self.saved.hCursor));
            }
        }
    }

    fn cursor_info() -> CURSORINFO {
        let mut info = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: the output structure declares its size.
        unsafe { GetCursorInfo(&mut info) }.unwrap();
        info
    }

    fn apply_cursor(surface: &Rc<Surface>, cursor: Cursor) {
        let mut style = surface.root.state().style.clone();
        style.cursor = cursor;
        surface.apply(&MountBatch {
            items: vec![MountItem::ViewStyle { id: ROOT_ID, style }],
        });
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop; moves and restores the mouse"]
    fn cursor_style_updates_without_mouse_motion() {
        let saved = cursor_info();
        let surface = Surface::new(Environment::default());
        let hwnd =
            crate::window::create(&surface, "NSH cursor regression", (320, 240), None, false)
                .unwrap();
        let mut desktop = Desktop {
            hwnd,
            saved,
            timer: 0,
        };
        apply_cursor(&surface, Cursor::Crosshair);
        crate::window::show(hwnd);

        let mut at = POINT { x: 100, y: 100 };
        // SAFETY: a live test window and a point in its client area. The
        // pointer is positioned once; later style batches must update it.
        unsafe {
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            )
            .unwrap();
            ClientToScreen(hwnd, &mut at).ok().unwrap();
            SetCursorPos(at.x, at.y).unwrap();
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            assert_eq!(
                WindowFromPoint(at),
                hwnd,
                "the test window must be under the mouse"
            );
            // Keep mouse input on this thread while observing the global
            // cursor, rather than relying on foreground activation policy.
            SetCapture(hwnd);
            assert_eq!(GetCapture(), hwnd);
            SendMessageW(
                hwnd,
                WM_SETCURSOR,
                Some(WPARAM(hwnd.0 as usize)),
                Some(LPARAM(HTCLIENT as isize)),
            );
            desktop.timer = SetTimer(Some(hwnd), 1, 30, None);
        }
        assert_ne!(desktop.timer, 0);
        // Let the initial physical move reach this window before checking
        // updates that must not depend on another move.
        // SAFETY: loads a shared system cursor.
        let initial = unsafe { LoadCursorW(None, IDC_CROSS) }.unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while cursor_info().hCursor != initial {
            if Instant::now() >= deadline {
                // SAFETY: queries this thread's cursor and the desktop's active window.
                let (local, foreground) = unsafe { (GetCursor(), GetForegroundWindow()) };
                panic!(
                    "initial crosshair did not appear: global={:?}, local={local:?}, foreground={foreground:?}, window={hwnd:?}, style={:?}, frame={:?}",
                    cursor_info().hCursor,
                    surface.root.state().style.cursor,
                    surface.root.state().frame
                );
            }
            desktop.tick();
        }

        for (cursor, expected) in [
            (Cursor::Pointer, Some(IDC_HAND)),
            (Cursor::None, None),
            (Cursor::Crosshair, Some(IDC_CROSS)),
        ] {
            desktop.tick();
            let before = cursor_info().ptScreenPos;
            assert_eq!(
                (before.x, before.y),
                (at.x, at.y),
                "mouse moved before {cursor:?}"
            );
            apply_cursor(&surface, cursor);
            // Read immediately after the batch, without another mouse event
            // or cursor request that could make the pre-fix code pass.
            let info = cursor_info();
            assert_eq!((info.ptScreenPos.x, info.ptScreenPos.y), (at.x, at.y));
            match expected {
                Some(id) => {
                    // SAFETY: loads a shared system cursor.
                    let expected = unsafe { LoadCursorW(None, id) }.unwrap();
                    assert_eq!(info.hCursor, expected, "cursor did not follow {cursor:?}");
                    assert_ne!(info.flags.0 & CURSOR_SHOWING.0, 0);
                }
                None => assert_eq!(info.flags.0 & CURSOR_SHOWING.0, 0, "cursor stayed visible"),
            }
        }

        // `vertical-text` shows a cursor of NSH's, not the upright I-beam.
        apply_cursor(&surface, Cursor::Text);
        let upright = cursor_info().hCursor;
        apply_cursor(&surface, Cursor::VerticalText);
        let info = cursor_info();
        assert_ne!(info.flags.0 & CURSOR_SHOWING.0, 0);
        assert_ne!(info.hCursor, upright, "vertical text kept the I-beam");
    }

    /// The opacity the animator has written into view `id`.
    fn animated_opacity(surface: &Surface, id: NodeId) -> Option<f32> {
        let view = surface.mounter.borrow().views.get(id).expect("the view");
        view.state().anim.opacity
    }

    #[test]
    fn window_commands_see_the_animated_values_set_before_them() {
        use nsh_core::{
            ViewKind,
            animation::{AnimationOp, AnimationProp},
            desktop::{DesktopCommand, WindowRequest},
        };

        let surface = Surface::new(Environment::default());
        // What the core sends for a window that fits its content (with no
        // window here, nothing is sized).
        let fit = || MountItem::Command {
            id: ROOT_ID,
            command: Command::Desktop(Box::new(DesktopCommand::Request(
                WindowRequest::SetContentSize {
                    width: None,
                    height: Some(Points(250.0)),
                },
            ))),
        };
        let set = |value| MountItem::Animation(AnimationOp::Set { node: 2, value });
        // A view entering with a fade, a window command, then more of the
        // batch: the command sees the value set before it.
        surface.apply(&MountBatch {
            items: vec![
                MountItem::Animation(AnimationOp::CreateValue {
                    node: 2,
                    value: 0.25,
                }),
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::AnimationBindings {
                    id: 2,
                    bindings: vec![(AnimationProp::Opacity, 2)],
                },
                fit(),
                set(0.75),
            ],
        });
        assert_eq!(animated_opacity(&surface, 2), Some(0.25));
        // A value bound before moves with no bindings sent again.
        surface.apply(&MountBatch {
            items: vec![set(0.5), fit()],
        });
        assert_eq!(animated_opacity(&surface, 2), Some(0.5));
        // Without a window command, the values are written once the
        // batches are applied, as before.
        surface.apply(&MountBatch {
            items: vec![set(1.0)],
        });
        assert_eq!(animated_opacity(&surface, 2), Some(0.5));
        surface.write_animations();
        assert_eq!(animated_opacity(&surface, 2), Some(1.0));
    }

    thread_local! {
        /// The root a test window's `WM_SIZE` looks under, and the opacity
        /// its view 2 had at each one ([`observe_sizes`]).
        static SIZED: RefCell<(Option<NshView>, Vec<Option<f32>>)> =
            const { RefCell::new((None, Vec::new())) };
        /// The window procedure [`observe_sizes`] wraps.
        static WRAPPED: Cell<isize> = const { Cell::new(0) };
    }

    /// Notes the opacity view 2 has when the window is sized, which the
    /// window draws it with in `WM_SIZE`, then hands the message on.
    unsafe extern "system" fn observe_sizes(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_SIZE {
            SIZED.with_borrow_mut(|(root, seen)| {
                let view = root
                    .as_ref()
                    .and_then(|root| root.child_views().into_iter().find(|v| v.id() == 2));
                seen.push(view.and_then(|v| v.state().anim.opacity));
            });
        }
        // SAFETY: the window's own procedure, read from it before it was
        // wrapped.
        unsafe {
            let wrapped = std::mem::transmute::<isize, WNDPROC>(WRAPPED.get());
            CallWindowProcW(wrapped, hwnd, msg, wparam, lparam)
        }
    }

    #[test]
    fn a_window_command_draws_the_animated_values_set_before_it() {
        use nsh_core::{
            ViewKind,
            animation::{AnimationOp, AnimationProp},
            desktop::{DesktopCommand, WindowRequest},
        };

        let surface = Surface::new(Environment::default());
        let hwnd =
            crate::window::create(&surface, "NSH window command", (320, 240), None, false).unwrap();
        SIZED.with_borrow_mut(|sized| *sized = (Some(surface.root.clone()), Vec::new()));
        let observe: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
            observe_sizes;
        // SAFETY: the test's own window, wrapped until it is destroyed.
        unsafe {
            WRAPPED.set(GetWindowLongPtrW(hwnd, GWLP_WNDPROC));
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, observe as usize as isize);
        }
        let fit = |height| MountItem::Command {
            id: ROOT_ID,
            command: Command::Desktop(Box::new(DesktopCommand::Request(
                WindowRequest::SetContentSize {
                    width: None,
                    height: Some(Points(height)),
                },
            ))),
        };
        // Two commands that size the (hidden) window, which draws at once,
        // with the value moved between them.
        surface.apply(&MountBatch {
            items: vec![
                MountItem::Animation(AnimationOp::CreateValue {
                    node: 2,
                    value: 0.25,
                }),
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::AnimationBindings {
                    id: 2,
                    bindings: vec![(AnimationProp::Opacity, 2)],
                },
                fit(250.0),
                MountItem::Animation(AnimationOp::Set {
                    node: 2,
                    value: 0.75,
                }),
                fit(300.0),
            ],
        });
        let seen = SIZED.with_borrow_mut(|(root, seen)| {
            *root = None;
            std::mem::take(seen)
        });
        // SAFETY: the test's own window.
        let _ = unsafe { DestroyWindow(hwnd) };
        assert_eq!(seen, [Some(0.25), Some(0.75)]);
    }

    fn pump_until(timeout: std::time::Duration, mut ready: impl FnMut() -> bool) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            pump();
            if ready() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Captures `hwnd`'s client area as DWM composes it (including
    /// DirectComposition visuals and flip-model swap chains) into top-down
    /// straight RGBA bytes.
    fn capture_window_rgba(hwnd: HWND) -> Result<(Vec<u8>, u32, u32), String> {
        use windows::Win32::{
            Graphics::Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
                DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
            },
            Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow},
        };
        // PW_CLIENTONLY | PW_RENDERFULLCONTENT.
        const FLAGS: u32 = 0x1 | 0x2;
        let mut rect = RECT::default();
        // SAFETY: plain GDI/PrintWindow calls on this thread's live window;
        // every GDI resource is released before returning.
        unsafe {
            GetClientRect(hwnd, &mut rect).map_err(|e| e.to_string())?;
            let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
            if w <= 0 || h <= 0 {
                return Err("window has empty client area".into());
            }
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0);
            let result = match bitmap {
                Ok(bitmap) => {
                    let old = SelectObject(dc, bitmap.into());
                    let printed = PrintWindow(hwnd, dc, PRINT_WINDOW_FLAGS(FLAGS)).as_bool();
                    let mut rgba =
                        std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize)
                            .to_vec();
                    SelectObject(dc, old);
                    let _ = DeleteObject(bitmap.into());
                    if printed {
                        for px in rgba.as_chunks_mut::<4>().0 {
                            px.swap(0, 2);
                            px[3] = 255;
                        }
                        Ok((rgba, w as u32, h as u32))
                    } else {
                        Err("PrintWindow failed".into())
                    }
                }
                Err(err) => Err(err.to_string()),
            };
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen);
            result
        }
    }

    fn sample_rgb(rgba: &[u8], width: u32, x: u32, y: u32) -> (u8, u8, u8) {
        let i = ((y * width + x) * 4) as usize;
        (rgba[i], rgba[i + 1], rgba[i + 2])
    }

    fn is_blue((r, g, b): (u8, u8, u8)) -> bool {
        b >= 180 && r <= 60 && g <= 60
    }

    fn is_red((r, g, b): (u8, u8, u8)) -> bool {
        r >= 180 && g <= 60 && b <= 60
    }

    /// Waits for DWM to latch the window's newly presented frame (observed via
    /// the base swap chain's blue corner pixel) after flushing DirectComposition.
    /// Returns `None` only when DWM composition is unavailable (headless session).
    fn capture_latched_frame(
        hwnd: HWND,
        composition: Option<&crate::compose::Composition>,
    ) -> Option<(Vec<u8>, u32, u32)> {
        capture_when(hwnd, composition, |rgba, w, h| {
            is_blue(sample_rgb(rgba, w, w / 10, h / 10))
        })
    }

    fn capture_when(
        hwnd: HWND,
        composition: Option<&crate::compose::Composition>,
        ready: impl Fn(&[u8], u32, u32) -> bool,
    ) -> Option<(Vec<u8>, u32, u32)> {
        use windows::Win32::Graphics::Dwm::DwmFlush;

        if let Some(c) = composition {
            c.wait_for_commit_for_test();
        }
        // SAFETY: queries compositor cadence; fails in headless sessions.
        if unsafe { DwmFlush() }.is_err() {
            return None;
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        loop {
            if let Some(c) = composition {
                c.wait_for_commit_for_test();
            }
            // SAFETY: waits for DWM to present committed composition visuals.
            let _ = unsafe { DwmFlush() };
            pump();
            let captured = capture_window_rgba(hwnd);
            match captured {
                Ok((rgba, w, h)) => {
                    if ready(&rgba, w, h) || std::time::Instant::now() >= deadline {
                        return Some((rgba, w, h));
                    }
                }
                Err(err) if std::time::Instant::now() >= deadline => {
                    panic!("PrintWindow failed while DWM composition is active: {err}");
                }
                Err(_) => {}
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn hidden_window_releases_swapchain_pauses_ticker_and_trims() {
        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow};

        let surface = Surface::new(Environment::default());
        let window = TestWindow(
            crate::window::create(&surface, "NSH hidden trim", (320, 240), None, false).unwrap(),
        );
        let hwnd = window.0;
        pump();
        // A newly created hidden window must not allocate a swap chain.
        assert!(surface.swap.borrow().is_none());

        // Showing and painting allocates the swap chain and runs the ticker.
        // SAFETY: the test's own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        pump();
        surface.paint();
        assert!(surface.swap.borrow().is_some());
        surface
            .frame_clients
            .borrow_mut()
            .push((Box::new(|_, _| Next::Frame), None));
        surface.ensure_ticking();
        if surface.composing() {
            assert!(
                surface
                    .ticker
                    .borrow()
                    .as_ref()
                    .is_some_and(|t| t.running_for_test()),
                "visible surface with active frame client must run ticker"
            );
        }

        // Hiding drops the swap chain, pauses the ticker, and trims Direct2D/DXGI.
        // SAFETY: the test's own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        pump();
        assert!(
            surface.swap.borrow().is_none(),
            "hiding window must release its swap chain"
        );
        assert!(
            !surface
                .ticker
                .borrow()
                .as_ref()
                .is_some_and(|t| t.running_for_test()),
            "hidden window must pause its frame ticker"
        );
        assert!(
            crate::gfx::is_trimmed(),
            "hiding last paintable window must trim graphics caches"
        );

        // Showing again restores cleanly via the real message loop (no manual
        // `surface.paint()` call): `WM_WINDOWPOSCHANGED` -> `visibility_changed`
        // -> `request_paint` -> `WM_PAINT` allocates a fresh swap chain.
        // SAFETY: the test's own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        pump();
        assert!(
            surface.swap.borrow().is_some(),
            "restoring hidden window must schedule and paint a fresh swap chain via WM_PAINT"
        );
    }

    /// The main window hidden and shown again is drawn before it is visible,
    /// as the app's own windows are (#7442).
    #[test]
    fn a_hidden_main_window_is_drawn_before_it_shows_again() {
        use nsh_core::desktop::{DesktopCommand, WindowRequest};

        let surface = Surface::new(Environment::default());
        let window = TestWindow(
            crate::window::create(&surface, "NSH shown again", (320, 240), None, false).unwrap(),
        );
        let hwnd = window.0;
        surface.main_unshown.set(false);
        let request = |request| {
            crate::chrome::command(&surface, &DesktopCommand::Request(request));
        };
        let drawn = || {
            surface
                .swap
                .borrow()
                .as_ref()
                .filter(|chain| chain.shows_a_frame())
                .map(|chain| chain.raw_ptr())
        };
        request(WindowRequest::Show);
        pump();
        assert!(drawn().is_some(), "shown at first");
        for reveal in [WindowRequest::Show, WindowRequest::Focus] {
            request(WindowRequest::Hide);
            pump();
            assert!(surface.swap.borrow().is_none(), "hidden, it keeps none");
            let name = format!("{reveal:?}");
            let seen = crate::app_window::tests::as_it_shows(hwnd, drawn, || request(reveal));
            assert_eq!(seen.len(), 1, "{name}");
            assert!(seen[0].is_some(), "{name}: it shows with no frame");
            assert_eq!(drawn(), seen[0], "{name}: the frame drawn first stays");
        }
    }

    #[test]
    fn first_show_preserves_pre_painted_swap_chain() {
        use windows::Win32::UI::WindowsAndMessaging::{SW_SHOWNOACTIVATE, ShowWindow};

        let surface = Surface::new(Environment::default());
        let window = TestWindow(
            crate::window::create(&surface, "NSH first show", (320, 240), None, false).unwrap(),
        );
        let hwnd = window.0;
        pump();
        // Prepare the first frame while hidden (as `show_main` / `first_show` do).
        surface.paint();
        let prepared_ptr = surface
            .swap
            .borrow()
            .as_ref()
            .expect("prepared swap chain")
            .raw_ptr();

        // Revealing the window sends pre-show `WM_SHOWWINDOW(TRUE)` before
        // `WS_VISIBLE` is set; that must NOT discard the prepared swap chain.
        // SAFETY: the test's own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        assert_eq!(
            surface.swap.borrow().as_ref().map(|s| s.raw_ptr()),
            Some(prepared_ptr),
            "WM_SHOWWINDOW(TRUE) must preserve the exact pre-painted swap chain"
        );
        pump();
        assert_eq!(
            surface.swap.borrow().as_ref().map(|s| s.raw_ptr()),
            Some(prepared_ptr),
            "prepared swap chain must stay intact through first show"
        );
    }

    /// Minimizing the main window releases its swap chain on
    /// `WM_SIZE(SIZE_MINIMIZED)`, and restoring via `ShowWindow(SW_RESTORE)`
    /// synchronously recreates the swap chain and presents a frame inside
    /// `WM_SIZE(SIZE_RESTORED)` before any asynchronous `WM_PAINT` is pumped.
    #[test]
    fn minimized_main_window_releases_swap_and_restores_synchronously_in_wm_size() {
        use nsh_core::{Color, Point, ViewKind};
        use windows::Win32::UI::WindowsAndMessaging::{
            SW_MINIMIZE, SW_RESTORE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
            SetWindowPos, ShowWindow,
        };

        if crate::gfx::get().is_err() {
            return;
        }
        let surface = Surface::new(Environment::default());
        let window = TestWindow(
            crate::window::create(&surface, "NSH minimize restore", (320, 240), None, false)
                .unwrap(),
        );
        let hwnd = window.0;
        // SAFETY: position and show the test window on screen without activation.
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                100,
                100,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        pump();

        let (w, h) = surface.size();
        let fill = NshView::new(2, ViewKind::View);
        fill.insert_before(&surface.root, None);
        {
            let mut s = fill.state_mut();
            s.frame = Bounds::new(
                Point::new(Points(0.0), Points(0.0)),
                Size::new(Points(w), Points(h)),
            );
            s.style.background_color = Color::rgba(20, 40, 230, 255);
        }
        surface.invalidate();
        surface.paint();
        assert!(
            surface
                .swap
                .borrow()
                .as_ref()
                .is_some_and(|chain| chain.shows_a_frame()),
            "visible main window must present its initial frame"
        );

        // Minimize -> `WM_SIZE(SIZE_MINIMIZED)` releases the swap chain and trims.
        // SAFETY: the test's own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        }
        pump();
        assert!(
            surface.swap.borrow().is_none(),
            "minimizing main window must release its swap chain"
        );
        assert!(
            crate::gfx::is_trimmed(),
            "minimizing last paintable window must trim graphics caches"
        );

        // Restore via `SW_RESTORE` (sends `WM_SIZE(SIZE_RESTORED)` synchronously,
        // without `WM_SHOWWINDOW`). Check BEFORE pumping `WM_PAINT` that the
        // swap chain is already recreated and has presented a frame.
        // SAFETY: the test's own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        assert!(
            surface
                .swap
                .borrow()
                .as_ref()
                .is_some_and(|chain| chain.shows_a_frame()),
            "SW_RESTORE must recreate swap chain and present synchronously inside WM_SIZE before WM_PAINT"
        );

        if let Some((rgba, cw, ch)) = capture_latched_frame(hwnd, None) {
            let center = sample_rgb(&rgba, cw, cw / 2, ch / 2);
            assert!(
                is_blue(center),
                "restored main window expected painted blue frame, got RGB {center:?}"
            );
        }
    }

    #[test]
    fn plugin_surface_composes_below_overlay_and_routes_input() {
        use nsh_core::{Color, InputConfig, NativeProps, PluginSurfaceProps, ViewKind};

        use crate::geom::rect;

        let surface = Surface::new(Environment::default());
        let window = TestWindow(
            crate::window::create(&surface, "NSH plugin composition", (320, 200), None, false)
                .unwrap(),
        );
        let hwnd = window.0;
        let (w, h) = surface.size();
        let viewport = rect(12.0, 8.0, w * 0.75 - 12.0, h - 16.0);
        surface.root.state_mut().style.background_color = Color::rgba(20, 220, 30, 255);
        let insert = |child| MountItem::Insert {
            parent: ROOT_ID,
            child,
            before: None,
        };
        surface.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::PluginSurface,
                },
                insert(2),
                MountItem::Frame {
                    id: 2,
                    frame: viewport,
                },
                MountItem::NativeProps {
                    id: 2,
                    props: NativeProps::PluginSurface(Box::new(PluginSurfaceProps {
                        source: Some(String::new()),
                        ..Default::default()
                    })),
                },
                MountItem::Create {
                    id: 4,
                    kind: ViewKind::View,
                },
                insert(4),
                MountItem::Frame {
                    id: 4,
                    frame: rect(w * 0.25, h * 0.25, w * 0.5, h * 0.5),
                },
            ],
        });
        let overlay = surface.view(4).unwrap();
        overlay.state_mut().style.background_color = Color::rgba(235, 30, 30, 255);
        overlay.state_mut().events.set(EventKind::Press, true);
        surface.record_events();
        let child = crate::native::plugin_child(&surface, &surface.view(2).unwrap()).unwrap();
        let dispatcher = child.hwnd();
        child.root.state_mut().style.background_color = Color::rgba(20, 40, 230, 255);
        let field = rect(0.0, h * 0.5 - 28.0, viewport.size.width.0, 40.0);
        child.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 6,
                    kind: ViewKind::Input,
                },
                insert(6),
                MountItem::Frame {
                    id: 6,
                    frame: field,
                },
                MountItem::Input {
                    id: 6,
                    config: Box::new(InputConfig::default()),
                },
                MountItem::InputContent {
                    id: 6,
                    content: rect(0.0, 0.0, viewport.size.width.0, 40.0),
                },
            ],
        });
        let input = child.view(6).unwrap();
        input.state_mut().events.set(EventKind::Wheel, true);
        overlay.state_mut().events.set(EventKind::Wheel, true);
        child.record_events();
        // SAFETY: these handles belong to this test thread.
        unsafe {
            assert!(!IsChild(hwnd, dispatcher).as_bool());
            SetWindowPos(
                hwnd,
                None,
                80,
                80,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
            .unwrap();
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        type Rgb = (u8, u8, u8);
        let check_frame = |expected: fn(Rgb, Rgb, Rgb) -> bool| {
            pump();
            let samples = |rgba: &[u8], w, h| {
                (
                    sample_rgb(rgba, w, w / 10, h / 10),
                    sample_rgb(rgba, w, w / 2, h / 2),
                    sample_rgb(rgba, w, w * 9 / 10, h / 2),
                )
            };
            // Holding a strong composition reference across Remove would
            // keep the last overlay layer alive and mask stale base pixels.
            if let Some((rgba, w, h)) =
                capture_when(hwnd, surface.composition().as_deref(), |rgba, w, h| {
                    let (corner, center, side) = samples(rgba, w, h);
                    expected(corner, center, side)
                })
            {
                let (corner, center, side) = samples(&rgba, w, h);
                assert!(
                    expected(corner, center, side),
                    "corner={corner:?} center={center:?} side={side:?}"
                );
            }
        };
        check_frame(|corner, center, _| is_blue(corner) && is_red(center));
        let type_char = |ch: char| {
            // SAFETY: dispatch a UTF-16 unit to the actual host window.
            unsafe { SendMessageW(hwnd, WM_CHAR, Some(WPARAM(ch as usize)), None) };
        };
        let exposed = (32.0, h * 0.5);
        let covered = (w * 0.5, h * 0.5);
        let wheel = |(x, y)| {
            crate::input::wheel(
                &surface,
                crate::input::WheelEvent {
                    x,
                    y,
                    dx: 0.0,
                    dy: 48.0,
                    precise: false,
                    modifiers: Default::default(),
                    time: surface.clock(),
                },
            )
        };
        wheel(exposed);
        wheel(covered);
        assert!(child.take_events().iter().any(|(id, _, payload)| {
            matches!(payload, EventPayload::Wheel(event) if *id == 6 && event.page_position.x == Points(20.0))
        }));
        assert!(
            surface
                .take_events()
                .iter()
                .any(|(id, kind, _)| *id == 4 && *kind == EventKind::Wheel)
        );
        crate::window::click(&surface, exposed, exposed);
        type_char('字');
        assert_eq!(crate::text_input::text_for_test(&input), "字");
        // SAFETY: exercise the host's actual window procedure on this UI thread.
        unsafe { SendMessageW(hwnd, WM_IME_STARTCOMPOSITION, None, None) };
        assert!(crate::text_input::composing_focused(&child));
        let (_, log) = crate::text_input::with_ime_reply_for_test(
            |child, owner| {
                // SAFETY: synchronous IME replies to the window being notified.
                unsafe { SendMessageW(owner, WM_IME_ENDCOMPOSITION, None, None) };
                assert!(!crate::text_input::composing_focused(child));
                // SAFETY: the result is one UTF-16 unit.
                unsafe { SendMessageW(owner, WM_CHAR, Some(WPARAM('文' as usize)), None) };
            },
            || crate::window::click(&surface, covered, covered),
        );
        assert_eq!(
            log,
            vec![(hwnd, windows::Win32::UI::Input::Ime::CPS_COMPLETE)]
        );
        assert_eq!(crate::text_input::text_for_test(&input), "字文");
        assert!(
            surface
                .take_events()
                .iter()
                .any(|(id, kind, _)| *id == 4 && *kind == EventKind::Press)
        );
        type_char('x');
        assert_eq!(crate::text_input::text_for_test(&input), "字文");
        surface.apply(&MountBatch {
            items: vec![MountItem::Frame {
                id: 4,
                frame: rect(w * 0.82, h * 0.25, w * 0.16, h * 0.5),
            }],
        });
        check_frame(|corner, center, side| is_blue(corner) && is_blue(center) && is_red(side));
        crate::window::click(&surface, covered, covered);
        assert_eq!(crate::text_input::focused(&child), Some(input.clone()));
        surface.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 8,
                    kind: ViewKind::Modal,
                },
                MountItem::ModalConfig {
                    id: 8,
                    config: nsh_core::ModalConfig {
                        animation: nsh_core::ModalAnimation::None,
                        ..Default::default()
                    },
                },
                insert(8),
                MountItem::Create {
                    id: 10,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 8,
                    child: 10,
                    before: None,
                },
                MountItem::Frame {
                    id: 10,
                    frame: rect(w * 0.4, h * 0.4, w * 0.2, h * 0.2),
                },
            ],
        });
        let scrim = surface.view(8).unwrap();
        scrim.state_mut().style.background_color = Color::rgba(0, 0, 0, 128);
        let button = surface.view(10).unwrap();
        button.state_mut().style.background_color = Color::rgba(235, 30, 30, 255);
        button.state_mut().events.set(EventKind::Press, true);
        scrim.changed();
        check_frame(|(r, g, b), center, _| {
            r < 35 && g < 45 && (100..=130).contains(&b) && is_red(center)
        });
        type_char('y');
        crate::window::click(&surface, covered, covered);
        assert!(
            surface
                .take_events()
                .iter()
                .any(|(id, kind, _)| *id == 10 && *kind == EventKind::Press)
        );
        assert_eq!(crate::text_input::text_for_test(&input), "字文");
        assert!(crate::text_input::focused(&child).is_none());
        surface.apply(&MountBatch {
            items: vec![MountItem::Remove { id: 8 }],
        });
        check_frame(|corner, center, side| is_blue(corner) && is_blue(center) && is_red(side));
        let weak = Rc::downgrade(&child);
        drop(child);
        surface.apply(&MountBatch {
            items: vec![MountItem::Remove { id: 2 }],
        });
        // SAFETY: querying the handle the removed plugin owned.
        assert!(!unsafe { IsWindow(Some(dispatcher)) }.as_bool());
        assert!(weak.upgrade().is_none());
        assert!(surface.composition().is_none());
        check_frame(|_, (r, g, b), side| r <= 60 && g >= 180 && b <= 60 && is_red(side));
    }

    #[test]
    fn composition_overlay_single_release_and_restore_preserves_visible_pixels() {
        use nsh_core::{Color, Point, ViewKind};
        use windows::Win32::{
            Graphics::DirectComposition::IDCompositionVisual2,
            UI::WindowsAndMessaging::{
                SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
                ShowWindow,
            },
        };

        struct TestComposed {
            _composition: Rc<crate::compose::Composition>,
            visual: IDCompositionVisual2,
        }

        impl Hosted for TestComposed {
            fn draw(&self, _cx: &mut crate::render::DrawCx<'_>, _size: (f32, f32)) {}

            fn composed(&self) -> bool {
                true
            }

            fn visual(&self) -> Option<IDCompositionVisual2> {
                Some(self.visual.clone())
            }
        }

        if crate::gfx::get().is_err() {
            return;
        }

        let surface = Surface::new(Environment::default());
        // Opaque top-level window (`base == None`) so `release_surface()` calls
        // `composition.release_surfaces()` strictly ONCE on a single hide
        // (never masked by a duplicate call through `surface.base`).
        let window = TestWindow(
            crate::window::create(
                &surface,
                "NSH overlay restore pixels",
                (240, 160),
                None,
                false,
            )
            .unwrap(),
        );
        let hwnd = window.0;
        // SAFETY: positions the test window on-screen without activating it.
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                80,
                80,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        pump();
        assert!(surface.base.borrow().is_none());
        assert!(surface.swap.borrow().is_none());

        let composition = surface.compose().expect("window composition");
        // SAFETY: creates a visual on the live DirectComposition device.
        let visual = unsafe { composition.device().CreateVisual() }.expect("composed visual");

        let (w, h) = surface.size();
        assert!(w > 40.0 && h > 40.0, "unexpected window size ({w}, {h})");

        // Layer below composed child (base swap chain): solid blue.
        let underlay = NshView::new(2, ViewKind::View);
        underlay.insert_before(&surface.root, None);
        {
            let mut s = underlay.state_mut();
            s.frame = Bounds::new(
                Point::new(Points(0.0), Points(0.0)),
                Size::new(Points(w), Points(h)),
            );
            s.style.background_color = Color::rgba(20, 40, 230, 255);
        }

        // Composed child splitting the render pass into a DirectComposition
        // overlay layer above it.
        let composed_host = NshView::new(3, ViewKind::View);
        composed_host.insert_before(&surface.root, None);
        {
            let mut s = composed_host.state_mut();
            s.frame = Bounds::new(
                Point::new(Points(0.0), Points(0.0)),
                Size::new(Points(w), Points(h)),
            );
            s.natives.push(crate::view::Native {
                item: Rc::new(TestComposed {
                    _composition: composition.clone(),
                    visual,
                }),
                rect: Bounds::new(
                    Point::new(Points(0.0), Points(0.0)),
                    Size::new(Points(w), Points(h)),
                ),
            });
        }

        // Overlay painted ABOVE the composed child (into DirectComposition
        // layer 0): solid red centered box.
        let overlay = NshView::new(4, ViewKind::View);
        overlay.insert_before(&surface.root, None);
        {
            let mut s = overlay.state_mut();
            s.frame = Bounds::new(
                Point::new(Points(w * 0.25), Points(h * 0.25)),
                Size::new(Points(w * 0.5), Points(h * 0.5)),
            );
            s.style.background_color = Color::rgba(235, 30, 30, 255);
        }

        // 1. Initial show through the real Win32 message loop (no manual paint).
        // SAFETY: the test's own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        assert!(
            pump_until(std::time::Duration::from_secs(2), || {
                surface.swap.borrow().is_some()
                    && composition
                        .layer_state_for_test(0)
                        .is_some_and(|(has_target, swap)| has_target && swap.is_some())
            }),
            "initial show did not paint base and overlay layer via WM_PAINT"
        );
        let initial_layer_swap = composition
            .layer_state_for_test(0)
            .and_then(|(_, swap)| swap)
            .expect("initial overlay layer swap");

        let initial_capture = capture_latched_frame(hwnd, Some(&composition));
        if let Some((ref rgba, cw, ch)) = initial_capture {
            let corner = sample_rgb(rgba, cw, cw / 10, ch / 10);
            let center = sample_rgb(rgba, cw, cw / 2, ch / 2);
            assert!(
                is_blue(corner),
                "initial underlay corner expected blue, got RGB {corner:?}"
            );
            assert!(
                is_red(center),
                "initial DirectComposition overlay center expected red, got RGB {center:?}"
            );
        }

        // 2. Single hide -> single `release_surfaces()` call.
        // SAFETY: the test's own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        pump();
        assert!(
            surface.swap.borrow().is_none(),
            "single hide must drop the base swap chain"
        );
        assert_eq!(
            composition.release_count_for_test(),
            1,
            "single hide must call Composition::release_surfaces strictly once"
        );
        assert_eq!(
            composition.layer_state_for_test(0),
            Some((false, None)),
            "single release must drop BOTH overlay layer target and swap chain"
        );

        // 3. Single restore through the real Win32 message loop (no manual paint).
        // SAFETY: the test's own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        assert!(
            pump_until(std::time::Duration::from_secs(2), || {
                surface.swap.borrow().is_some()
                    && composition
                        .layer_state_for_test(0)
                        .is_some_and(|(has_target, swap)| has_target && swap.is_some())
            }),
            "single restore did not repaint base and overlay layer via WM_PAINT"
        );
        let restored_layer_swap = composition
            .layer_state_for_test(0)
            .and_then(|(_, swap)| swap)
            .expect("restored overlay layer swap");
        assert_ne!(
            restored_layer_swap, initial_layer_swap,
            "restore must allocate and attach a fresh overlay swap chain"
        );

        if let Some((initial_rgba, iw, ih)) = initial_capture {
            let (restored_rgba, rw, rh) = capture_latched_frame(hwnd, Some(&composition))
                .expect("restored PrintWindow capture after DWM flush");
            assert_eq!((rw, rh), (iw, ih));
            let corner = sample_rgb(&restored_rgba, rw, rw / 10, rh / 10);
            let center = sample_rgb(&restored_rgba, rw, rw / 2, rh / 2);
            assert!(
                is_blue(corner),
                "restored underlay corner expected blue, got RGB {corner:?}"
            );
            assert!(
                is_red(center),
                "restored DirectComposition overlay center expected red (not invisible/blue), got RGB {center:?}"
            );
            // Verify the interior of the overlay matches the initial frame.
            for y in (rh * 3 / 8)..(rh * 5 / 8) {
                for x in (rw * 3 / 8)..(rw * 5 / 8) {
                    let a = sample_rgb(&initial_rgba, iw, x, y);
                    let b = sample_rgb(&restored_rgba, rw, x, y);
                    assert!(
                        a.0.abs_diff(b.0) <= 2 && a.1.abs_diff(b.1) <= 2 && a.2.abs_diff(b.2) <= 2,
                        "restored overlay pixel at ({x}, {y}) diverged: initial={a:?} restored={b:?}"
                    );
                }
            }

            // 4. Negative control: detaching the overlay visual while keeping
            // its swap chain populated must make the center pixel drop back to
            // the blue underlay in the captured composited output, proving this
            // test detects detached DirectComposition visuals.
            composition.detach_layer_visual_for_test(0);
            let (detached_rgba, dw, dh) = capture_latched_frame(hwnd, Some(&composition))
                .expect("negative-control PrintWindow capture");
            let detached_corner = sample_rgb(&detached_rgba, dw, dw / 10, dh / 10);
            let detached_center = sample_rgb(&detached_rgba, dw, dw / 2, dh / 2);
            assert!(is_blue(detached_corner));
            assert!(
                is_blue(detached_center),
                "detaching overlay visual must expose blue underlay at center, got RGB {detached_center:?}"
            );
        }
    }

    /// A composition installed by `compose` for a hosted item is
    /// released when the last such item closes (partial frames
    /// resume); one restored by a transplant stays.
    #[test]
    fn a_host_installed_composition_is_released_when_no_host_remains() {
        let surface = Surface::new(Environment::default());
        let _window = TestWindow(
            crate::window::create(&surface, "test/host-closed", (120, 80), None, false).unwrap(),
        );
        pump();

        // Kept alive as a hosted item would keep it, dropped as one
        // would be when it closes.
        let hosted = surface.compose().expect("window composition");
        assert!(surface.composition().is_some());
        surface.note_host_closed();
        assert!(
            surface.composition().is_none(),
            "no hosted item remains: partial frames resume"
        );
        drop(hosted);

        let restored = surface.compose().expect("window composition");
        assert!(surface.transplant(Some(restored), None, true));
        surface.note_host_closed();
        assert!(
            surface.composition().is_some(),
            "a transplant-restored composition stays"
        );
    }

    #[test]
    fn dropping_last_surface_releases_thread_gfx_resources() {
        // Run on a fresh thread so other tests' surfaces on this thread do not
        // affect the thread-local `SURFACES` / `GFX` lifecycle.
        std::thread::spawn(|| {
            let s1 = Surface::new(Environment::default());
            let s2 = Surface::new(Environment::default());

            let weak_gfx = {
                let gfx = crate::gfx::get().expect("initialize thread gfx");
                Rc::downgrade(&gfx)
            };
            let gen_before = crate::gfx::generation();
            assert_eq!(weak_gfx.strong_count(), 1);
            let backdrops = crate::backdrop::supported();
            if backdrops {
                crate::backdrop::compositor().expect("make the thread's compositor");
            }

            // Dropping one surface while another remains alive keeps the cached
            // device intact.
            drop(s1);
            assert_eq!(
                weak_gfx.strong_count(),
                1,
                "thread Gfx must stay cached while another Surface is live"
            );
            assert_eq!(crate::gfx::generation(), gen_before);
            assert_eq!(
                crate::backdrop::is_cached(),
                backdrops,
                "the backdrops' compositor must stay cached while another Surface is live"
            );

            // Dropping the last surface on this thread releases the cached
            // device and bumps the generation so stale caches cannot reuse it.
            drop(s2);
            assert_eq!(
                weak_gfx.strong_count(),
                0,
                "dropping the last Surface must release thread-local Gfx"
            );
            assert_ne!(crate::gfx::generation(), gen_before);
            assert!(
                !crate::backdrop::is_cached(),
                "dropping the last Surface must release the backdrops' compositor"
            );

            // A subsequent surface / gfx lookup on the same thread re-creates
            // a working device and compositor cleanly, and the process-wide DirectWrite
            // factory remains usable.
            let _dwrite = crate::gfx::dwrite();
            let s3 = Surface::new(Environment::default());
            let recreated = crate::gfx::get().expect("recreate thread gfx after release");
            let weak_recreated = Rc::downgrade(&recreated);
            drop(recreated);
            assert_eq!(weak_recreated.strong_count(), 1);
            if backdrops {
                crate::backdrop::compositor()
                    .and_then(|compositor| compositor.CreateSpriteVisual())
                    .expect("recreate the compositor after release");
            }
            drop(s3);
            assert_eq!(weak_recreated.strong_count(), 0);
            assert!(!crate::backdrop::is_cached());
        })
        .join()
        .expect("isolated surface lifecycle thread panicked");
    }

    #[test]
    fn dropping_last_surface_releases_the_threads_directwrite_objects() {
        // What each cache's first use on the UI thread makes, and whether the
        // cache holds it.
        type Cache = (&'static str, fn(), fn() -> bool);
        let caches: [Cache; 5] = [
            (
                "the caption buttons' glyphs",
                || drop(crate::chrome::icon_format()),
                crate::chrome::is_cached,
            ),
            (
                "the frame rate overlay's fonts",
                || assert!(crate::fps::fonts().is_some()),
                crate::fps::is_cached,
            ),
            (
                "a native component's placeholder",
                || assert!(crate::native::placeholder_format().is_some()),
                crate::native::is_cached,
            ),
            (
                "the emoji presentation's fonts",
                || {
                    let format = crate::fps::fonts().expect("formats").label();
                    let text: Vec<u16> = "\u{2764}\u{FE0F}".encode_utf16().collect();
                    // SAFETY: a DirectWrite call with a live format.
                    let layout = unsafe {
                        crate::gfx::dwrite().CreateTextLayout(&text, &format, 99.0, 99.0)
                    }
                    .expect("lay out an emoji");
                    crate::text::apply_variation_selectors_for_family(
                        &layout, &text, None, 400, false,
                    );
                },
                crate::text::presentation_fonts_cached,
            ),
            (
                "a text field's line height",
                || assert!(crate::text_input::line_pitch(&Default::default()) > 0.0),
                crate::text_input::is_cached,
            ),
        ];
        std::thread::spawn(move || {
            // Twice: a surface made after the release fills them again.
            for _ in 0..2 {
                let first = Surface::new(Environment::default());
                let last = Surface::new(Environment::default());
                for (name, fill, cached) in caches {
                    fill();
                    assert!(cached(), "{name} is kept");
                }
                drop(first);
                for (name, _, cached) in caches {
                    assert!(cached(), "{name} is kept while a surface is live");
                }
                drop(last);
                for (name, _, cached) in caches {
                    assert!(!cached(), "{name} outlived the last surface");
                }
            }
        })
        .join()
        .expect("isolated DirectWrite cache thread panicked");
    }

    #[test]
    fn transient_errors_present1_invalidarg_and_defer_failure_recover() {
        use windows::Win32::{
            Foundation::E_INVALIDARG,
            Graphics::Dxgi::{
                DXGI_ERROR_MODE_CHANGE_IN_PROGRESS, DXGI_ERROR_NOT_CURRENTLY_AVAILABLE,
            },
        };

        if crate::gfx::get().is_err() {
            return;
        }
        let surface = Surface::new(Environment::default());
        let window = TestWindow(
            crate::window::create(&surface, "NSH retry recovery", (240, 160), None, false).unwrap(),
        );
        // SAFETY: showing our test window without stealing focus.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                window.0,
                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE,
            );
        }
        pump();
        surface.release_surface();
        assert!(surface.swap.borrow().is_none());

        // 1. Transient `SwapChain::new` error retries via WM_NSH_PAINT and recovers.
        crate::gfx::fail_next_swap_create(DXGI_ERROR_NOT_CURRENTLY_AVAILABLE);
        surface.paint();
        assert!(surface.swap.borrow().is_none());
        assert!(surface.retry_armed.get());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while surface.swap.borrow().is_none() && std::time::Instant::now() < deadline {
            pump();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(surface.swap.borrow().is_some());
        assert_eq!(surface.retry_count.get(), 0);

        // Wait until the swap chain has a free latency token before injecting
        // synchronous faults.
        let wait_ready = |surface: &Rc<Surface>| {
            let dl = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while std::time::Instant::now() < dl {
                if surface
                    .swap
                    .borrow()
                    .as_ref()
                    .is_some_and(|s| s.wait_ready())
                {
                    return;
                }
                pump();
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };

        // 2. Partial `Present1` `E_INVALIDARG` recovers via full redraw.
        let child = NshView::new(901, nsh_core::ViewKind::View);
        child.insert_before(&surface.root, None);
        child.state_mut().frame = Bounds::new(
            nsh_core::Point::new(Points(10.0), Points(10.0)),
            Size::new(Points(40.0), Points(30.0)),
        );
        wait_ready(&surface);
        surface.invalidate_view(&child);
        crate::gfx::fail_next_present(E_INVALIDARG);
        surface.paint();
        assert!(surface.retry_armed.get());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while (!surface
            .swap
            .borrow()
            .as_ref()
            .is_some_and(|s| s.shows_a_frame())
            || surface.retry_armed.get())
            && std::time::Instant::now() < deadline
        {
            pump();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            surface
                .swap
                .borrow()
                .as_ref()
                .is_some_and(|s| s.shows_a_frame())
        );
        assert_eq!(surface.retry_count.get(), 0);

        // 3. Transient `ResizeBuffers` error drops the broken chain and recovers.
        wait_ready(&surface);
        surface.pixels.set((260, 170));
        crate::gfx::fail_next_resize(DXGI_ERROR_MODE_CHANGE_IN_PROGRESS);
        surface.paint();
        assert!(surface.swap.borrow().is_none());
        assert!(surface.retry_armed.get());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while surface
            .swap
            .borrow()
            .as_ref()
            .is_none_or(|s| s.size != (260, 170) || !s.shows_a_frame())
            && std::time::Instant::now() < deadline
        {
            pump();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(surface.swap.borrow().as_ref().unwrap().size, (260, 170));

        // 4. `RegisterWaitForSingleObject` failure falls back to drawing instead
        // of wedging `ready()`.
        crate::gfx::fail_next_register_wait();
        let ready = surface.swap.borrow().as_ref().unwrap().ready();
        assert!(
            ready,
            "defer() registration failure must fall back to ready=true"
        );
        let _ = window;
    }

    #[test]
    fn permanent_error_retry_cap_and_hide_cancel_timer() {
        use windows::Win32::{
            Foundation::E_FAIL, Graphics::Dxgi::DXGI_ERROR_NOT_CURRENTLY_AVAILABLE,
        };

        if crate::gfx::get().is_err() {
            return;
        }
        let surface = Surface::new(Environment::default());
        let window = TestWindow(
            crate::window::create(&surface, "NSH retry cap", (220, 140), None, false).unwrap(),
        );
        // SAFETY: showing our test window without stealing focus.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                window.0,
                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE,
            );
        }
        pump();
        surface.release_surface();

        // Permanent error stops immediately without arming a retry.
        crate::gfx::fail_next_swap_create(E_FAIL);
        surface.paint();
        assert!(!surface.retry_armed.get());
        assert_eq!(surface.retry_count.get(), 0);
        assert!(!surface.invalid.get());

        // Attempt 0 (0 ms WM_NSH_PAINT) and attempt 1 (50 ms RETRY_TIMER) arm
        // cleanly, and `RETRY_TIMER` fires on the window's own HWND to recover.
        crate::gfx::fail_next_swap_create(DXGI_ERROR_NOT_CURRENTLY_AVAILABLE);
        surface.paint();
        assert_eq!(surface.retry_count.get(), 1);
        assert!(surface.retry_armed.get());

        crate::gfx::fail_next_swap_create(DXGI_ERROR_NOT_CURRENTLY_AVAILABLE);
        surface.paint(); // attempt 1 -> arms 50 ms RETRY_TIMER on hwnd
        assert_eq!(surface.retry_count.get(), 2);
        assert!(surface.retry_armed.get());

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while surface.swap.borrow().is_none() && std::time::Instant::now() < deadline {
            pump();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            surface.swap.borrow().is_some(),
            "RETRY_TIMER on the window HWND must recover after backoff"
        );
        assert_eq!(surface.retry_count.get(), 0);

        // Exhausting all retry slots stops spinning cleanly.
        surface.release_surface();
        for _ in 0..=RETRY_DELAYS_MS.len() {
            crate::gfx::fail_next_swap_create(DXGI_ERROR_NOT_CURRENTLY_AVAILABLE);
            surface.paint();
        }
        assert!(!surface.retry_armed.get());
        assert!(!surface.invalid.get());

        // Hiding the window while a retry timer is armed cancels the timer.
        surface.invalidate();
        crate::gfx::fail_next_swap_create(DXGI_ERROR_NOT_CURRENTLY_AVAILABLE);
        surface.paint();
        crate::gfx::fail_next_swap_create(DXGI_ERROR_NOT_CURRENTLY_AVAILABLE);
        surface.paint();
        assert!(surface.retry_armed.get());
        // SAFETY: hiding our own test window.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                window.0,
                windows::Win32::UI::WindowsAndMessaging::SW_HIDE,
            );
        }
        surface.visibility_changed();
        assert!(!surface.retry_armed.get());
        assert_eq!(surface.retry_count.get(), 0);
        let _ = window;
    }

    #[test]
    fn select_highlight_updates_the_trigger_without_repainting_it() {
        let surface = Surface::new(Default::default());
        surface.without_shader_renderer();
        let apply = |item| surface.mounter.borrow_mut().apply(&surface, &item);
        apply(MountItem::Create {
            id: 2,
            kind: nsh_core::ViewKind::View,
        });
        apply(MountItem::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        });
        let trigger = surface.view(2).expect("mounted trigger");
        let before = trigger.changes();
        let mut props = trigger.state().props.clone();
        for row in [Some(4), Some(6), None] {
            props.accessibility.active_descendant = row;
            apply(MountItem::ViewProps {
                id: 2,
                props: props.clone(),
            });
            assert_eq!(trigger.state().props.accessibility.active_descendant, row);
            assert_eq!(trigger.changes(), before);
        }

        // A visual change in the same batch must still invalidate the view.
        props.accessibility.active_descendant = Some(4);
        props.beyond_root = true;
        apply(MountItem::ViewProps { id: 2, props });
        assert_ne!(trigger.changes(), before);
    }

    #[test]
    fn editor_sink_keeps_damage_and_does_not_delay_other_views() {
        use std::sync::atomic::AtomicUsize;
        let surface = Surface::new(Environment::default());
        let sink = NshView::new(11, nsh_core::ViewKind::Input);
        let sibling = NshView::new(12, nsh_core::ViewKind::View);
        sink.insert_before(&surface.root, None);
        sibling.insert_before(&surface.root, None);
        let _ = surface.take_damage();
        let wakes = Arc::new(AtomicUsize::new(0));
        let calls = wakes.clone();
        *surface.terminal_wake.borrow_mut() = Some(Arc::new(move || {
            calls.fetch_add(1, Ordering::Relaxed);
        }));
        surface.typing_in_sink(&sink, || {
            sink.changed();
            assert!(surface.has_damage());
            assert_eq!(wakes.load(Ordering::Relaxed), 0);
            let _editing_style = sibling.state_mut();
            sibling.changed();
            assert_eq!(wakes.load(Ordering::Relaxed), 1);
        });
        let _ = surface.take_damage();
        assert!(!sink.is_queued_in(ROOT_ID));
        // Simulate a focus/IME change outside the synchronous character edit.
        sink.changed();
        assert_eq!(wakes.load(Ordering::Relaxed), 2);
        let _ = surface.take_damage();
        pump_until(Duration::from_millis(45), || false);
        assert_eq!(wakes.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn editor_sink_without_a_document_batch_still_requests_paint() {
        let surface = Surface::new(Environment::default());
        let sink = NshView::new(11, nsh_core::ViewKind::Input);
        sink.insert_before(&surface.root, None);
        let _ = surface.take_damage();
        let requested = Arc::new(AtomicBool::new(false));
        let wake = requested.clone();
        *surface.terminal_wake.borrow_mut() = Some(Arc::new(move || {
            wake.store(true, Ordering::Relaxed);
        }));
        surface.typing_in_sink(&sink, || sink.changed());
        assert!(!requested.load(Ordering::Relaxed));
        assert!(pump_until(Duration::from_secs(1), || requested.load(Ordering::Relaxed)));
        assert!(surface.has_damage());
    }

    #[test]
    fn damage_tracks_single_dirty_view_and_resets_to_full() {
        let surface = Surface::new(Environment::default());
        let damage = Damage::new_full(ROOT_ID);
        assert!(
            damage.take_for(&surface.root).is_none(),
            "initial damage is full"
        );
        assert!(
            damage.take_for(&surface.root).is_none(),
            "clean damage with no dirtied views falls back to full WM_PAINT"
        );

        let child = NshView::new(2, nsh_core::ViewKind::View);
        child.insert_before(&surface.root, None);
        child.state_mut().frame = Bounds::new(
            nsh_core::Point::new(Points(12.0), Points(24.0)),
            Size::new(Points(80.0), Points(30.0)),
        );
        damage.view(&child);
        let dirty = damage
            .take_for(&surface.root)
            .expect("single view dirty rect");
        assert_eq!(dirty.len(), 1);
        assert_eq!(dirty[0].left, 11.0);
        assert_eq!(dirty[0].top, 23.0);
        assert_eq!(dirty[0].right, 93.0);
        assert_eq!(dirty[0].bottom, 55.0);

        // A root carrying its own transform falls back to full redraw so
        // partial damage never clips against root-local coordinates.
        surface
            .root
            .state_mut()
            .style
            .transform
            .push(nsh_core::TransformKind::TranslateX, 100.0);
        damage.view(&child);
        assert!(
            damage.take_for(&surface.root).is_none(),
            "transformed root must fall back to full damage"
        );
        surface.root.state_mut().style.transform = Default::default();

        damage.whole();
        assert!(
            damage.take_for(&surface.root).is_none(),
            "whole() sets full damage"
        );
    }

    #[test]
    fn cross_root_reparent_invalidates_both_source_and_destination_roots() {
        let root_a = NshView::new(ROOT_ID, nsh_core::ViewKind::View);
        let root_b = NshView::new(100, nsh_core::ViewKind::View);
        let damage_a = Rc::new(Damage::new_full(ROOT_ID));
        let damage_b = Rc::new(Damage::new_full(100));
        {
            let da = damage_a.clone();
            root_a.set_invalidate(Rc::new(move |target| match target {
                InvalidateTarget::All => da.whole(),
                InvalidateTarget::View(v) => da.view(v),
                InvalidateTarget::ViewRect(v, r) => da.view_rect(v, r),
                InvalidateTarget::DetachedRect(r) => da.invalidate_detached_rect(r),
            }));
        }
        {
            let db = damage_b.clone();
            root_b.set_invalidate(Rc::new(move |target| match target {
                InvalidateTarget::All => db.whole(),
                InvalidateTarget::View(v) => db.view(v),
                InvalidateTarget::ViewRect(v, r) => db.view_rect(v, r),
                InvalidateTarget::DetachedRect(r) => db.invalidate_detached_rect(r),
            }));
        }
        let parent_a = NshView::new(10, nsh_core::ViewKind::View);
        parent_a.insert_before(&root_a, None);
        let child = NshView::new(2, nsh_core::ViewKind::View);
        child.insert_before(&parent_a, None);
        // Settle both roots as after a completed frame.
        let _ = damage_a.take_for(&root_a);
        let _ = damage_b.take_for(&root_b);
        let parent_stamp_before = parent_a.changes();
        assert!(!damage_a.full.get());
        assert!(!damage_b.full.get());

        // Direct cross-root move: BOTH roots invalidate and former ancestor
        // stamp advances so shader effects in root_a re-capture children.
        child.insert_before(&root_b, None);
        assert!(parent_a.changes() > parent_stamp_before);
        assert!(
            damage_a.full.get(),
            "source root must be invalidated on cross-root reparent"
        );
        assert!(
            damage_b.full.get(),
            "destination root must be invalidated on cross-root reparent"
        );
        assert_eq!(child.queued_in(), None);

        // Separate `Remove(B)` -> `Insert(A)` sequence (overlay move):
        // removing snapshots `child`'s painted rect into B's detached damage;
        // inserting into A still invalidates A and B's drain keeps B's old rect.
        let _ = damage_a.take_for(&root_a);
        let _ = damage_b.take_for(&root_b);
        child.set_painted(Some(crate::render::rect_f(5.0, 5.0, 20.0, 20.0)));
        child.unparent();
        child.insert_before(&root_a, None);
        assert!(
            damage_a.full.get(),
            "destination root must invalidate after Remove(B) -> Insert(A)"
        );
        let b_dirty = damage_b
            .take_for(&root_b)
            .expect("source root retains old painted area of removed view");
        assert_eq!(b_dirty.len(), 1);
        assert_eq!(b_dirty[0].left, 5.0);
        assert_eq!(b_dirty[0].right, 25.0);
    }

    /// `Remove(A) -> Insert(B)` where destination B paints first and overwrites
    /// `child.painted` with B's disjoint rect must still leave A's damage
    /// covering A's old rect (and never B's rect).
    #[test]
    fn cross_root_remove_then_insert_destination_paints_first_preserves_source_damage() {
        let root_a = NshView::new(ROOT_ID, nsh_core::ViewKind::View);
        let root_b = NshView::new(100, nsh_core::ViewKind::View);
        let damage_a = Rc::new(Damage::new_full(ROOT_ID));
        let damage_b = Rc::new(Damage::new_full(100));
        {
            let da = damage_a.clone();
            root_a.set_invalidate(Rc::new(move |target| match target {
                InvalidateTarget::All => da.whole(),
                InvalidateTarget::View(v) => da.view(v),
                InvalidateTarget::ViewRect(v, r) => da.view_rect(v, r),
                InvalidateTarget::DetachedRect(r) => da.invalidate_detached_rect(r),
            }));
        }
        let b_invalidated = Rc::new(Cell::new(false));
        {
            let db = damage_b.clone();
            let b_inv = b_invalidated.clone();
            root_b.set_invalidate(Rc::new(move |target| {
                b_inv.set(true);
                match target {
                    InvalidateTarget::All => db.whole(),
                    InvalidateTarget::View(v) => db.view(v),
                    InvalidateTarget::ViewRect(v, r) => db.view_rect(v, r),
                    InvalidateTarget::DetachedRect(r) => db.invalidate_detached_rect(r),
                }
            }));
        }
        let child = NshView::new(2, nsh_core::ViewKind::View);
        child.insert_before(&root_a, None);
        let _ = damage_a.take_for(&root_a);
        let _ = damage_b.take_for(&root_b);
        b_invalidated.set(false);

        // Child was painted in A at (10, 15, 50, 45), then also marked dirty in
        // A before being detached (`queued_in == Some(ROOT_ID)`).
        child.set_painted(Some(crate::render::rect_f(10.0, 15.0, 40.0, 30.0)));
        child.changed();
        child.unparent();

        // Insert into B at a disjoint rect and paint B FIRST, overwriting
        // `child.painted` with B's coordinates.
        child.insert_before(&root_b, None);
        assert!(
            b_invalidated.get(),
            "destination B must actually be scheduled for a repaint on cross-root insert"
        );
        assert!(
            damage_b.full.get(),
            "destination B must mark full damage after cross-root insert"
        );
        assert!(
            damage_b.take_for(&root_b).is_none(),
            "destination B must redraw whole after cross-root insert"
        );
        child.set_painted(Some(crate::render::rect_f(200.0, 220.0, 60.0, 30.0)));

        // Now A drains its damage: A must still clear its old (10..50, 15..45)
        // area and never read B's (200..260, 220..250) rect.
        let a_dirty = damage_a
            .take_for(&root_a)
            .expect("source A must retain snapshotted old painted rect");
        assert_eq!(a_dirty.len(), 1);
        assert_eq!(a_dirty[0].left, 10.0);
        assert_eq!(a_dirty[0].top, 15.0);
        assert_eq!(a_dirty[0].right, 50.0);
        assert_eq!(a_dirty[0].bottom, 45.0);
    }

    /// `items_placed` releases its `RefMut` before callbacks, never replays
    /// untouched stale rectangles, and real `ComponentItem` child HWNDs move
    /// cleanly between main window A and AppWindow B in both paint orders
    /// (including partial source repaints and clipping against B's client rect).
    #[test]
    fn items_placed_qualifies_hides_by_owner_hwnd() {
        use windows::{
            Win32::{
                Graphics::Gdi::MapWindowPoints,
                UI::WindowsAndMessaging::{
                    CreateWindowExW, DestroyWindow, GetParent, GetWindowRect, IsWindowVisible,
                    WINDOW_EX_STYLE, WS_CHILD, WS_POPUP,
                },
            },
            core::w,
        };

        // 1. Verify `items_placed` drops `placed.borrow_mut()` before calling
        //    `placed_in` so re-entrant teardown clearing `placed` never panics,
        //    and untouched retained entries are NOT replayed with stale rects.
        type PlacedList = RefCell<Vec<(Rc<dyn Hosted>, RECT)>>;
        struct NoopHosted;
        impl Hosted for NoopHosted {
            fn draw(&self, _cx: &mut crate::render::DrawCx<'_>, _size: (f32, f32)) {}
        }
        let sibling: Rc<dyn Hosted> = Rc::new(NoopHosted);
        let sentinel: Rc<dyn Hosted> = Rc::new(NoopHosted);
        let shared_placed: Rc<PlacedList> = Rc::new(RefCell::new(Vec::new()));
        let probe_calls = Rc::new(Cell::new(0));
        let sentinel_for_probe = sentinel.clone();
        struct ReentrantProbeWithSentinel {
            placed: Rc<PlacedList>,
            calls: Rc<Cell<usize>>,
            sentinel: Rc<dyn Hosted>,
        }
        impl Hosted for ReentrantProbeWithSentinel {
            fn draw(&self, _cx: &mut crate::render::DrawCx<'_>, _size: (f32, f32)) {}

            fn placed_in(&self, _owner: HWND, _rect: Option<RECT>) {
                self.calls.set(self.calls.get() + 1);
                // Must not panic with BorrowMutError and must not be
                // overwritten when `items_placed` returns.
                let mut list = self.placed.borrow_mut();
                list.clear();
                list.push((
                    self.sentinel.clone(),
                    RECT {
                        left: 1,
                        top: 2,
                        right: 3,
                        bottom: 4,
                    },
                ));
            }
        }
        let probe: Rc<dyn Hosted> = Rc::new(ReentrantProbeWithSentinel {
            placed: shared_placed.clone(),
            calls: probe_calls.clone(),
            sentinel: sentinel_for_probe,
        });
        let owner_fake = HWND(0x1001 as *mut _);
        let r0 = RECT {
            left: 0,
            top: 0,
            right: 40,
            bottom: 40,
        };
        let r1 = RECT {
            left: 60,
            top: 0,
            right: 90,
            bottom: 40,
        };
        shared_placed.borrow_mut().push((probe.clone(), r0));
        shared_placed.borrow_mut().push((sibling.clone(), r1));
        // Partial repaint disjoint from r0 and r1: untouched items stay retained
        // WITHOUT calling `placed_in`.
        let disjoint = [RECT {
            left: 100,
            top: 100,
            right: 120,
            bottom: 120,
        }];
        items_placed(owner_fake, &shared_placed, Vec::new(), Some(&disjoint));
        assert_eq!(
            probe_calls.get(),
            0,
            "untouched retained entry must not replay stale positive placement"
        );
        assert_eq!(shared_placed.borrow().len(), 2);
        // Full repaint removing `probe` while retaining `sibling`: callback
        // replaces `shared_placed` with `sentinel` re-entrantly; `items_placed`
        // must NOT overwrite it with `[sibling]` on return.
        items_placed(owner_fake, &shared_placed, vec![(sibling, r1)], None);
        assert_eq!(probe_calls.get(), 1);
        assert_eq!(shared_placed.borrow().len(), 1);
        assert!(
            Rc::ptr_eq(&shared_placed.borrow()[0].0, &sentinel),
            "re-entrant mutation of `placed` inside `placed_in` must not be overwritten"
        );

        // 2. Real Win32 child HWND hosted by `ComponentItem` moved between
        //    narrow main window A (200px) and wide AppWindow B (600px), testing
        //    both `B then A` (with partial source repaint + full source hide)
        //    and `A then B` paint orders.
        struct ChildHwndComponent {
            hwnd: HWND,
        }
        impl crate::native::NativeComponent for ChildHwndComponent {
            fn set_prop(&mut self, _name: &str, _value: Option<&nsh_core::JsonValue>) {}

            fn window(&self) -> Option<HWND> {
                Some(self.hwnd)
            }
        }
        impl Drop for ChildHwndComponent {
            fn drop(&mut self) {
                // SAFETY: destroys the test's own child window.
                unsafe {
                    let _ = DestroyWindow(self.hwnd);
                }
            }
        }

        let surface = Surface::new(Environment::default());
        let main_win = TestWindow(
            crate::window::create(&surface, "NSH owner A", (200, 180), None, false).unwrap(),
        );
        pump();
        let hwnd_a = main_win.0;
        let child_hwnd = {
            // SAFETY: creates a plain static child window owned by this thread.
            unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!(""),
                    WS_POPUP | WS_CHILD,
                    0,
                    0,
                    40,
                    40,
                    Some(hwnd_a),
                    None,
                    None,
                    None,
                )
            }
            .expect("child hwnd")
        };
        surface.native.components().register(
            "test/hwnd-move",
            Rc::new(move |_| Box::new(ChildHwndComponent { hwnd: child_hwnd })),
        );
        surface.start(EngineConfig::new(nsh_engine::App::Rust(
            nsh_core::element::Root::new::<Still>(|| ()),
        )));
        let mut open_opts = nsh_core::desktop::OpenWindow::default();
        open_opts.options = nsh_core::desktop::WindowOptions::new("window-602");
        open_opts.options.kind = nsh_core::desktop::WindowKind::Normal;
        open_opts.options.attributes =
            nsh_core::desktop::WindowAttributes::for_kind(open_opts.options.kind);
        surface.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 601,
                    kind: nsh_core::ViewKind::Native,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 601,
                    before: None,
                },
                MountItem::Component {
                    id: 601,
                    name: "test/hwnd-move".into(),
                },
                MountItem::Create {
                    id: 602,
                    kind: nsh_core::ViewKind::Modal,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 602,
                    before: None,
                },
                MountItem::Command {
                    id: 602,
                    command: Command::Desktop(Box::new(
                        nsh_core::desktop::DesktopCommand::OpenWindow(Box::new(open_opts)),
                    )),
                },
            ],
        });
        let hwnd_b = crate::app_window::hwnd_of(&surface, 602).expect("app window B");
        crate::window::fit_content(hwnd_a, (200, 180));
        crate::window::fit_content(hwnd_b, (600, 300));
        // SAFETY: show test windows without stealing focus so Win32
        // `IsWindowVisible(child_hwnd)` reflects the child's own visibility.
        unsafe {
            let _ = ShowWindow(hwnd_a, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(hwnd_b, SW_SHOWNOACTIVATE);
        }
        pump();
        let root_b = crate::app_window::root_view(&surface, 602).expect("root B");
        let comp_view = surface.views.get(601).expect("component view");
        let hosted = comp_view.state().natives[0].item.clone();

        // Initially drawn in A at (10, 10, 60, 50).
        let rect_a = RECT {
            left: 10,
            top: 10,
            right: 60,
            bottom: 50,
        };
        let placed_a = RefCell::new(Vec::new());
        let placed_b = RefCell::new(Vec::new());
        items_placed(hwnd_a, &placed_a, vec![(hosted.clone(), rect_a)], None);
        // SAFETY: plain queries on the test's own windows.
        unsafe {
            assert_eq!(GetParent(child_hwnd).ok(), Some(hwnd_a));
            assert!(IsWindowVisible(child_hwnd).as_bool());
        }

        // Move view 601 from A -> B, place at x=350 (OUTSIDE A's 200px width,
        // INSIDE B's 600px width!) and paint B FIRST.
        comp_view.unparent();
        comp_view.insert_before(&root_b, None);
        let rect_b = RECT {
            left: 350,
            top: 20,
            right: 430,
            bottom: 70,
        };
        items_placed(hwnd_b, &placed_b, vec![(hosted.clone(), rect_b)], None);
        // SAFETY: plain queries on the test's own windows.
        unsafe {
            assert_eq!(
                GetParent(child_hwnd).ok(),
                Some(hwnd_b),
                "B must adopt child HWND"
            );
            assert!(
                IsWindowVisible(child_hwnd).as_bool(),
                "child at x=350 must remain visible using B's 600px client bounds (not A's 200px)"
            );
            let mut wr = RECT::default();
            GetWindowRect(child_hwnd, &mut wr).unwrap();
            let mut pts = [
                windows::Win32::Foundation::POINT {
                    x: wr.left,
                    y: wr.top,
                },
                windows::Win32::Foundation::POINT {
                    x: wr.right,
                    y: wr.bottom,
                },
            ];
            MapWindowPoints(None, Some(hwnd_b), &mut pts);
            assert_eq!((pts[0].x, pts[0].y, pts[1].x, pts[1].y), (350, 20, 430, 70));
        }

        // Now source A performs a partial repaint disjoint from rect_a (must
        // neither hide nor move B's child), followed by a full repaint (emits
        // `placed_in(hwnd_a, None)`, which MUST NOT hide B's child).
        let a_partial = [RECT {
            left: 120,
            top: 120,
            right: 160,
            bottom: 160,
        }];
        items_placed(hwnd_a, &placed_a, Vec::new(), Some(&a_partial));
        items_placed(hwnd_a, &placed_a, Vec::new(), None);
        // SAFETY: plain queries on the test's own windows.
        unsafe {
            assert_eq!(GetParent(child_hwnd).ok(), Some(hwnd_b));
            assert!(
                IsWindowVisible(child_hwnd).as_bool(),
                "late partial or full paint on old owner A must not hide child adopted by B"
            );
            let mut wr = RECT::default();
            GetWindowRect(child_hwnd, &mut wr).unwrap();
            let mut pts = [
                windows::Win32::Foundation::POINT {
                    x: wr.left,
                    y: wr.top,
                },
                windows::Win32::Foundation::POINT {
                    x: wr.right,
                    y: wr.bottom,
                },
            ];
            MapWindowPoints(None, Some(hwnd_b), &mut pts);
            assert_eq!(
                (pts[0].x, pts[0].y, pts[1].x, pts[1].y),
                (350, 20, 430, 70),
                "late partial or full paint on old owner A must not move child adopted by B"
            );
        }

        // Now move view 601 back B -> A into a hidden state (A does NOT draw
        // it), and verify B's `None` hides it instead of stranding it visible.
        comp_view.unparent();
        comp_view.insert_before(&surface.root, None);
        items_placed(hwnd_b, &placed_b, Vec::new(), None);
        // SAFETY: plain query on the test's own child window.
        unsafe {
            assert!(
                !IsWindowVisible(child_hwnd).as_bool(),
                "moving a child into another window that has not painted it yet must still let the old owner hide it"
            );
        }
        // Then new owner A paints and re-adopts + shows it.
        items_placed(hwnd_a, &placed_a, vec![(hosted, rect_a)], None);
        // SAFETY: plain queries on the test's own windows.
        unsafe {
            assert_eq!(GetParent(child_hwnd).ok(), Some(hwnd_a));
            assert!(IsWindowVisible(child_hwnd).as_bool());
        }
        surface.stop();
    }

    #[test]
    fn draining_old_root_damage_does_not_borrow_destination_root_state() {
        let root_a = NshView::new(ROOT_ID, nsh_core::ViewKind::View);
        let root_b = NshView::new(700, nsh_core::ViewKind::Modal);
        let damage_a = Rc::new(Damage::new_full(ROOT_ID));
        let damage_b = Rc::new(Damage::new_full(700));
        let da = damage_a.clone();
        root_a.set_invalidate(Rc::new(move |target| match target {
            crate::view::InvalidateTarget::All => da.whole(),
            crate::view::InvalidateTarget::View(v) => da.view(v),
            crate::view::InvalidateTarget::ViewRect(v, r) => da.view_rect(v, r),
            crate::view::InvalidateTarget::DetachedRect(r) => da.invalidate_detached_rect(r),
        }));
        let db = damage_b.clone();
        root_b.set_invalidate(Rc::new(move |target| match target {
            crate::view::InvalidateTarget::All => db.whole(),
            crate::view::InvalidateTarget::View(v) => db.view(v),
            crate::view::InvalidateTarget::ViewRect(v, r) => db.view_rect(v, r),
            crate::view::InvalidateTarget::DetachedRect(r) => db.invalidate_detached_rect(r),
        }));
        // Drain initial full frames so both queues track per-view damage.
        let _ = damage_a.take_for(&root_a);
        let _ = damage_b.take_for(&root_b);

        let child = NshView::new(701, nsh_core::ViewKind::View);
        child.insert_before(&root_a, None);
        // Repeatedly remove and reinsert in the same root before a paint:
        // must not push duplicate entries into `dirty`.
        child.unparent();
        child.insert_before(&root_a, None);
        child.unparent();
        child.insert_before(&root_a, None);
        assert_eq!(
            damage_a.dirty.borrow().len(),
            1,
            "same-root remove+reinsert before paint must not duplicate dirty entries"
        );

        // Move child to root B, hold `root_b.state_mut()`, and drain A's
        // damage queue — must reject the stale entry by Rc::ptr_eq without
        // borrowing `root_b`'s state.
        child.unparent();
        child.insert_before(&root_b, None);
        let _b_state_lock = root_b.state_mut();
        let _ = damage_a.take_for(&root_a);
    }

    #[test]
    fn stop_while_mounter_or_nav_borrowed_defers_via_ui_thread() {
        let surface = Surface::new(Environment::default());
        surface.mounter.borrow_mut().apply(
            &surface,
            &MountItem::Create {
                id: 501,
                kind: nsh_core::ViewKind::View,
            },
        );
        assert!(surface.views.get(501).is_some());

        // 1. Holding `mounter` during `stop()` defers via `ui_thread` instead
        // of panicking on a conflicting `RefCell` borrow.
        {
            let _m = surface.mounter.borrow_mut();
            surface.stop();
            assert!(surface.stop_deferred.get());
            assert!(surface.views.get(501).is_some());
        }
        pump();
        assert!(!surface.stop_deferred.get());
        assert!(
            surface.views.get(501).is_none(),
            "deferred stop must clear mounted views once mounter borrow drops"
        );

        // 2. Holding `nav` during `stop()` also defers cleanly via `ui_thread`.
        surface.mounter.borrow_mut().apply(
            &surface,
            &MountItem::Create {
                id: 502,
                kind: nsh_core::ViewKind::View,
            },
        );
        {
            let _n = surface.nav.borrow_mut();
            surface.stop();
            assert!(surface.stop_deferred.get());
        }
        pump();
        assert!(!surface.stop_deferred.get());
        assert!(
            surface.views.get(502).is_none(),
            "deferred stop must clear mounted views once nav borrow drops"
        );
    }

    #[test]
    fn hiding_window_drops_cached_image_bitmaps_and_repaints_on_restore() {
        use nsh_core::{Point, ViewKind};
        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow};

        std::thread::spawn(|| {
            if crate::gfx::get().is_err() {
                return;
            }
            let surface = Surface::new(Environment::default());
            let window = TestWindow(
                crate::window::create(&surface, "NSH image bitmap trim", (160, 120), None, false)
                    .unwrap(),
            );
            let hwnd = window.0;
            pump();

            let (w, h) = surface.size();
            let img = NshView::new(2, ViewKind::Image);
            img.insert_before(&surface.root, None);
            {
                let mut s = img.state_mut();
                s.frame = Bounds::new(
                    Point::new(Points(0.0), Points(0.0)),
                    Size::new(Points(w), Points(h)),
                );
                s.image = Some(crate::image::ImageState::loaded_for_test(64, 64.0));
            }

            // Show and paint -> uploads the 64x64 image GPU bitmap into `BITMAPS`.
            // SAFETY: the test's own window.
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            pump();
            surface.invalidate();
            surface.paint();
            assert!(surface.swap.borrow().is_some());
            assert_eq!(
                crate::image::bitmap_cache_stats(),
                (1, 64 * 64 * 4),
                "painting an image view must cache its GPU bitmap"
            );

            // Hide -> releases swap chain, trims gfx, and must drop cached image GPU bitmaps
            // while keeping the decoded CPU picture on the image view.
            // SAFETY: the test's own window.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            pump();
            assert!(surface.swap.borrow().is_none());
            assert!(crate::gfx::is_trimmed());
            assert_eq!(
                crate::image::bitmap_cache_stats(),
                (0, 0),
                "hiding last paintable window must drop cached image GPU BITMAPS"
            );
            assert!(
                img.state()
                    .image
                    .as_ref()
                    .is_some_and(crate::image::ImageState::has_picture_for_test),
                "hiding window must preserve decoded CPU picture on the view"
            );

            // Show again -> message loop repaints and lazily recreates the GPU bitmap.
            // SAFETY: the test's own window.
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            assert!(
                pump_until(std::time::Duration::from_secs(2), || {
                    surface.swap.borrow().is_some()
                }),
                "restoring hidden window must repaint its swap chain"
            );
            assert!(!crate::gfx::is_trimmed());
            assert_eq!(
                crate::image::bitmap_cache_stats(),
                (1, 64 * 64 * 4),
                "restoring hidden window must lazily recreate the cached image GPU bitmap"
            );

            drop(window);
            drop(surface);
        })
        .join()
        .expect("isolated surface image trim thread panicked");
    }

    #[test]
    fn surface_lookup_returns_empty_during_tls_teardown_and_reentrant_borrow() {
        // 1. Real TLS teardown order: register one probe before `SURFACES` is
        //    initialized and one after so that regardless of LIFO/FIFO TLS
        //    destructor order, at least one probe drops after `SURFACES` has
        //    already been destroyed.
        struct TlsExitProbe {
            key: u64,
            saw_destroyed_tls: Arc<AtomicBool>,
        }

        impl Drop for TlsExitProbe {
            fn drop(&mut self) {
                if SURFACES.try_with(|_| ()).is_err() {
                    assert!(Surface::all().is_empty());
                    assert!(Surface::by_key(self.key).is_none());
                    self.saw_destroyed_tls.store(true, Ordering::Release);
                }
            }
        }

        thread_local! {
            static BEFORE_PROBE: RefCell<Option<TlsExitProbe>> = const { RefCell::new(None) };
            static AFTER_PROBE: RefCell<Option<TlsExitProbe>> = const { RefCell::new(None) };
        }

        let saw_destroyed_tls = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&saw_destroyed_tls);
        std::thread::spawn(move || {
            BEFORE_PROBE.with(|slot| {
                *slot.borrow_mut() = Some(TlsExitProbe {
                    key: 0,
                    saw_destroyed_tls: Arc::clone(&flag),
                });
            });

            let surface = Surface::new(Environment::default());
            let key = surface.key();
            assert_eq!(Surface::all().len(), 1);
            assert!(Surface::by_key(key).is_some());

            BEFORE_PROBE.with(|slot| {
                if let Some(probe) = slot.borrow_mut().as_mut() {
                    probe.key = key;
                }
            });
            AFTER_PROBE.with(|slot| {
                *slot.borrow_mut() = Some(TlsExitProbe {
                    key,
                    saw_destroyed_tls: flag,
                });
            });

            drop(surface);
        })
        .join()
        .expect("TLS teardown thread panicked");

        assert!(
            saw_destroyed_tls.load(Ordering::Acquire),
            "at least one TLS exit probe must run after SURFACES is destroyed"
        );

        // 2. Re-entrant mutable borrow of `SURFACES` while a surface is live.
        std::thread::spawn(|| {
            let surface = Surface::new(Environment::default());
            let key = surface.key();
            assert_eq!(Surface::all().len(), 1);
            assert!(Surface::by_key(key).is_some());

            SURFACES.with(|s| {
                let _guard = s.borrow_mut();
                assert!(Surface::all().is_empty());
                assert!(Surface::by_key(key).is_none());
            });

            assert_eq!(Surface::all().len(), 1);
            assert!(Surface::by_key(key).is_some());
            drop(surface);
        })
        .join()
        .expect("re-entrant borrow thread panicked");
    }

    #[test]
    fn release_surface_unplaces_composed_items_once() {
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
        struct DestroyOnDrop(HWND);
        impl Drop for DestroyOnDrop {
            fn drop(&mut self) {
                // SAFETY: destroying the test app host window.
                let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.0) };
            }
        }

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let _cleanup = DestroyOnDrop(app.hwnd());
        let surface = app.surface().clone();
        let hwnd = surface.hwnd();
        assert!(!hwnd.is_invalid());
        let calls = Rc::new(RefCell::new(Vec::new()));
        surface.composed.borrow_mut().push(Rc::new(ComposedProbe {
            calls: calls.clone(),
        }));

        // Even with no resident swap chain (e.g. after device loss), a hidden
        // window's visibility sync still unplaces its composed items.
        surface.visibility_changed();
        assert_eq!(&*calls.borrow(), &[(hwnd, false)]);
        assert!(surface.composed.borrow().is_empty());

        // Releasing again while hidden does not replay `placed(None)`.
        surface.release_surface();
        assert_eq!(calls.borrow().len(), 1);
    }

    #[test]
    fn stop_clears_composed_without_calling_placed_none() {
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
        struct DestroyOnDrop(HWND);
        impl Drop for DestroyOnDrop {
            fn drop(&mut self) {
                // SAFETY: destroying the test app host window.
                let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.0) };
            }
        }

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let _cleanup = DestroyOnDrop(app.hwnd());
        let surface = app.surface().clone();
        let calls = Rc::new(RefCell::new(Vec::new()));
        surface.composed.borrow_mut().push(Rc::new(ComposedProbe {
            calls: calls.clone(),
        }));

        surface.stop();
        surface.release_surface();
        assert!(calls.borrow().is_empty());
        assert!(surface.composed.borrow().is_empty());
    }

    #[test]
    fn stop_clears_composed_visuals_from_base_composition() {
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
        struct DestroyOnDrop(HWND);
        impl Drop for DestroyOnDrop {
            fn drop(&mut self) {
                // SAFETY: destroying the test window.
                let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.0) };
            }
        }

        if crate::gfx::get().is_err() {
            return;
        }
        let surface = Surface::new(Environment::default());
        let Ok(hwnd) = crate::window::create(&surface, "NSH stop composed", (120, 80), None, true)
        else {
            return;
        };
        let _cleanup = DestroyOnDrop(hwnd);
        let Ok(composition) = surface.compose() else {
            return;
        };
        // SAFETY: creating a visual on the live DirectComposition device.
        let Ok(visual) = (unsafe { composition.device().CreateVisual() }) else {
            return;
        };
        composition.arrange(&[Some(visual)], &[]);
        assert_eq!(composition.order_len_for_test(), 1);

        let calls = Rc::new(RefCell::new(Vec::new()));
        surface.composed.borrow_mut().push(Rc::new(ComposedProbe {
            calls: calls.clone(),
        }));

        surface.stop();
        assert!(calls.borrow().is_empty());
        assert!(surface.composed.borrow().is_empty());
        assert_eq!(composition.order_len_for_test(), 0);
    }

    #[test]
    fn shrinking_scroll_content_schedules_an_immediate_deadline() {
        use nsh_core::ViewKind;

        let surface = Surface::new(Environment::default());
        surface.apply(&MountBatch {
            items: vec![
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
                    frame: crate::geom::rect(0.0, 0.0, 200.0, 200.0),
                },
                MountItem::ScrollContent {
                    id: 2,
                    size: Size::new(Points(200.0), Points(5000.0)),
                },
                MountItem::Command {
                    id: 2,
                    command: Command::ScrollTo {
                        x: Points(0.0),
                        y: Points(4000.0),
                        animated: false,
                    },
                },
            ],
        });
        let t0 = surface.clock();
        surface.step_frame_clients_at(t0);
        assert!(!surface.has_frame_deadline_for_test());
        surface.apply(&MountBatch {
            items: vec![MountItem::ScrollContent {
                id: 2,
                size: Size::new(Points(200.0), Points(500.0)),
            }],
        });
        assert!(
            surface.has_frame_deadline_for_test(),
            "shrinking content past the offset must arm an immediate frame deadline even without display frames"
        );
        let t1 = surface.clock();
        surface.step_frame_clients_at(t1);
        let offset = surface.view(2).and_then(|v| {
            let st = v.state();
            st.scroll.as_ref().map(|s| s.reported(st.frame.size).y.0)
        });
        assert_eq!(offset, Some(300.0));
        assert!(!surface.animating());
        surface.stop();
    }

    #[test]
    fn animating_ignores_drawing_only_frame_clients_and_tracks_finite_deadlines() {
        use nsh_core::{
            AlertDialogRequest, DialogButton, DialogButtonStyle, KeyframeAnimation, Keyframes,
            Transition, TransitionProps, ViewKind, ViewStyle,
            animation::{AnimationOp, AnimationProp, Driver, Easing},
        };

        let surface = Surface::new(Environment::default());
        assert!(!surface.animating());

        // 1. A drawing-only `on_frame_at(None, ...)` client (GPU view, endless
        // shader) never marks the surface animating.
        let keep_drawing = Rc::new(Cell::new(true));
        let drawing = keep_drawing.clone();
        surface.on_frame_at(None, move |_, _| {
            if drawing.get() {
                Next::Frame
            } else {
                Next::Done
            }
        });
        assert!(!surface.animating());
        let t0 = surface.clock();
        surface.step_frame_clients_at(t0 + 0.016);
        assert!(!surface.animating());
        keep_drawing.set(false);
        surface.step_frame_clients_at(t0 + 0.032);
        assert!(!surface.animating());

        // 2. An `on_draw_frame` client (playing video, image load fade) drops
        // its initial wake deadline on its first tick and stays non-animating
        // while it keeps drawing.
        let keep_video = Rc::new(Cell::new(true));
        let video = keep_video.clone();
        surface.on_draw_frame(move |_, _| video.get());
        assert!(surface.animating());
        surface.step_frame_clients_at(t0 + 0.048);
        assert!(!surface.animating());
        surface.step_frame_clients_at(t0 + 0.064);
        assert!(!surface.animating());
        keep_video.set(false);
        surface.step_frame_clients_at(t0 + 0.080);
        assert!(!surface.animating());

        // 3. Endless repeating CSS keyframes (`iterations: None`) never mark
        // the surface animating, while a finite transition joining that same
        // spinning view marks it animating until the transition settles.
        surface.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            ],
        });
        let view = surface.view(2).expect("view 2");
        view.state_mut().style.animation = Some(KeyframeAnimation::new(Keyframes::Spin));
        crate::transition::style_changed(&surface, &view, &ViewStyle::default());
        assert!(
            !surface.animating(),
            "endless repeating keyframes must not mark the surface animating"
        );
        surface.step_frame_clients_at(t0 + 0.100);
        assert!(!surface.animating());

        let old_style = {
            let mut s = view.state_mut();
            let mut tr = Transition::default();
            tr.properties = TransitionProps(TransitionProps::OPACITY);
            tr.duration = 200.0;
            s.style.transition = Some(tr);
            (*s.style).clone()
        };
        view.state_mut().style.opacity = 0.25;
        crate::transition::style_changed(&surface, &view, &old_style);
        assert!(
            surface.animating(),
            "finite transition joining a spinning view must immediately mark the surface animating"
        );
        surface.step_frame_clients_at(t0 + 0.150);
        assert!(surface.animating());
        surface.step_frame_clients_at(t0 + 0.400);
        assert!(
            !surface.animating(),
            "once the finite transition settles, the remaining endless keyframe must not keep animating() true"
        );
        surface.apply(&MountBatch {
            items: vec![MountItem::Delete { id: 2 }],
        });
        surface.step_frame_clients_at(t0 + 0.416);

        // 4. A scroll view's pull-to-refresh reveal and dismissal animate with
        // finite deadlines, while the steady refresh spinner in between (and
        // indicator fade) is drawing-only, and an animated `ScrollTo` joining
        // the spinner marks `animating()` until settled.
        let t_refresh = surface.clock();
        surface.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 3,
                    kind: ViewKind::Scroll,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 3,
                    before: None,
                },
                MountItem::Frame {
                    id: 3,
                    frame: crate::geom::rect(0.0, 0.0, 200.0, 200.0),
                },
                MountItem::ScrollContent {
                    id: 3,
                    size: Size::new(Points(200.0), Points(1000.0)),
                },
                MountItem::Refreshing {
                    id: 3,
                    refreshing: true,
                },
            ],
        });
        assert!(
            surface.animating(),
            "revealing the pull-to-refresh inset is a finite scroll animation"
        );
        surface.step_frame_clients_at(t_refresh + 0.400);
        assert!(
            !surface.frame_clients.borrow().is_empty(),
            "the refresh spinner keeps ticking for drawing"
        );
        assert!(
            !surface.animating(),
            "steady pull-to-refresh spinner must not mark the surface animating"
        );
        let scroll_view = surface.view(3).expect("scroll view 3");
        crate::scroll::command(
            &surface,
            &scroll_view,
            &Command::ScrollTo {
                x: Points(0.0),
                y: Points(160.0),
                animated: true,
            },
        );
        assert!(
            surface.animating(),
            "animated ScrollTo joining a refreshing scroll view must mark the surface animating"
        );
        let t_scroll = surface.clock();
        surface.step_frame_clients_at(t_scroll + 0.050);
        assert!(surface.animating());
        surface.step_frame_clients_at(t_scroll + 1.000);
        assert!(
            !surface.animating(),
            "once ScrollTo arrives, no finite scroll animation remains"
        );
        surface.apply(&MountBatch {
            items: vec![MountItem::Delete { id: 3 }],
        });
        surface.step_frame_clients_at(t_scroll + 1.016);

        // 5. Finite `Animator` graph animations mark `animating()` until completion.
        surface.apply(&MountBatch {
            items: vec![
                MountItem::Animation(AnimationOp::CreateValue {
                    node: 10,
                    value: 0.0,
                }),
                MountItem::Create {
                    id: 4,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 4,
                    before: None,
                },
                MountItem::AnimationBindings {
                    id: 4,
                    bindings: vec![(AnimationProp::Opacity, 10)],
                },
                MountItem::Animation(AnimationOp::Start {
                    node: 10,
                    animation: 1,
                    driver: Driver::Timing {
                        to: 1.0,
                        duration_ms: 200.0,
                        easing: Easing::Linear,
                        delay_ms: 0.0,
                        frame_rate: None,
                    },
                }),
            ],
        });
        assert!(surface.animating());
        surface.anim.borrow_mut().tick(10.0);
        surface.write_animations();
        assert!(surface.animating());
        surface.anim.borrow_mut().tick(10.5);
        surface.write_animations();
        assert!(!surface.animating());

        // 6. System `AlertDialog` fade-in and fade-out stay `animating()` across
        // their full finite durations until settled / detached.
        let req = AlertDialogRequest {
            id: 7,
            title: Some("Confirm".into()),
            message: None,
            buttons: vec![DialogButton {
                text: "OK".into(),
                style: DialogButtonStyle::Default,
            }],
            cancelable: true,
            sheet: false,
            input: None,
        };
        crate::system::show_dialog(&surface, ROOT_ID, &req);
        assert!(surface.animating());
        surface.step_frame_clients_at(20.0);
        assert!(
            surface.animating(),
            "AlertDialog fade-in must remain animating after its first frame"
        );
        surface.step_frame_clients_at(20.05);
        assert!(surface.animating());
        surface.step_frame_clients_at(20.20);
        assert!(!surface.animating());

        crate::system::command(&surface, ROOT_ID, &Command::CloseDialog(7));
        assert!(surface.animating());
        surface.step_frame_clients_at(21.0);
        assert!(
            surface.animating(),
            "AlertDialog fade-out must remain animating until drop_overlay runs"
        );
        surface.step_frame_clients_at(21.15);
        assert!(!surface.animating());

        surface.stop();
    }
}
