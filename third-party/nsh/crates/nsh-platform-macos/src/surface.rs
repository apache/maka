//! One surface: an engine thread and the views it mounts on the main
//! thread.
//!
//! The engine thread hands each commit to [`Sink`], which queues it and
//! wakes the main thread once (`DispatchQueue::main`); the main thread
//! drains the queue and applies every batch in order ([`Surface::drain`]).
//! Native animations and JS frame requests run on one display link while
//! there is something to do. It drives every window of the surface, the
//! app's own too, and AppKit fires a view's link only while some of the
//! view's window shows on a screen, so it is made from the root view of a
//! window that shows ([`crate::window::link_root`]): the main window's
//! while it shows, else that of a window of the app's own; it moves when
//! that window hides, closes, is minimized or covered
//! ([`Surface::follow_windows`]). While native animations or the
//! platform's own (scroll glides) run, batches wait for the start of the
//! next frame and each frame applies them for at most
//! [`FRAME_BATCHES`] ([`Surface::apply_queued`]): a scroll glide's frames
//! are not delayed by batches landing between them, and several batches
//! (list binds while scrolling) spread over frames instead of one frame
//! taking them all. An idle surface applies a batch as soon as it lands:
//! freeing the views a batch deleted, and an image's ended wait for its
//! size, do not make later batches wait ([`Surface::defers_batches`]).
//!
//! The one exception to "the main thread never waits for JS": when the
//! window resizes the root ([`Surface::resized`]) or a window of the
//! app's own resizes its root ([`crate::window::resized`]), the main
//! thread waits for the engine's layout at the new size, at most
//! [`RESIZE_WAIT`], and applies it before AppKit draws the window at that
//! size. Without it the content shows a frame late during a live resize,
//! and not at all during AppKit's animated resizes (zoom, full screen):
//! those run the run loop in a private mode (`_NSMoveTimerRunLoopMode`)
//! where the main queue does not drain, so the window grew around stale
//! content and showed its background in the new area until the animation
//! ended. An engine that misses the deadline (JS busy) is not waited for
//! again until it catches up, so a slow app resizes as before, a frame or
//! more behind; meanwhile each step applies, without waiting, what the
//! engine finished since the last one, or an animated resize would show
//! the size of the step that missed until it ended (#4353).

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    path::PathBuf,
    rc::{Rc, Weak},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, Sender};
use dispatch2::{DispatchQueue, DispatchQueueGlobalPriority, GlobalQueueIdentifier};
use nsh_core::{EventKind, EventPayload, MountBatch, MountItem, NodeId, Points, ROOT_ID, Size};
use nsh_engine::{
    Chunk, Engine, EngineConfig, EngineControl, Environment, MainThreadTask, MountSink,
    perf::PerfMonitor,
};
use nsh_platform_apple::core_text::DeviceScale;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained, sel,
};
use objc2_foundation::{NSObject, NSObjectProtocol};
use objc2_quartz_core::{CADisplayLink, CATransaction};
use rustc_hash::FxHashMap;

use crate::{animation::UiAnimation, mount::Mounter, text::CoreTextEngine, view::NshView};

/// What the engine thread sends the main thread.
enum Message {
    /// A batch, when the engine handed it over (while a performance
    /// monitor measures), and the pictures of its texts the engine thread
    /// painted ([`crate::text::prerender_into`]).
    Batch(MountBatch, Option<Instant>, crate::text::Rasters),
    /// The engine finished handling events up to this count.
    Handled(u64),
    Error(String),
    Frame,
    HotUpdateFailed,
    /// The engine laid root `id` out at this size: the app's root
    /// ([`ROOT_ID`], [`MountSink::resized`]) or a window of the app's own
    /// ([`MountSink::root_resized`]).
    Resized(NodeId, Size<Points>),
    /// The app imports chunk `id` (`import()` of a split bundle), which its
    /// bundle does not hold ([`MountSink::load_chunk`]).
    LoadChunk(String),
    /// A function the app runs on the main thread
    /// ([`MountSink::run_on_main_thread`]), after the batches before it.
    Run(MainThreadTask),
    /// A multiline edit's layout has arrived, even if the box stayed the same size.
    RevealCaret(NodeId, u32),
    /// Texts painted again out of sparse atlases once the batches kept
    /// quiet ([`crate::text::compact_rasters`]).
    Moved(crate::text::Rasters),
}

/// A batch with `rasters` is about to wait behind `queued`: the batches
/// waiting right before it (back to the first message that is not a batch,
/// which may read what they mount) let go of the texts it painted again
/// ([`crate::text::Rasters::supersede`]). While the main thread falls
/// behind (a busy machine, a label that ticks on every batch), each
/// waiting batch held a 4–8 MiB atlas of pictures that would show for a
/// frame at most, and what the queue held grew with it; now only the last
/// batch to paint a text holds its picture.
fn supersede(queued: &mut VecDeque<Message>, rasters: &crate::text::Rasters) {
    let mut later: rustc_hash::FxHashSet<NodeId> = rasters.ids().collect();
    for message in queued.iter_mut().rev() {
        if later.is_empty() {
            break;
        }
        let Message::Batch(batch, _, earlier) = message else {
            break;
        };
        earlier.supersede(&mut batch.items, &mut later);
    }
}

/// How long the main thread waits for the layout at a new window size
/// (a frame at 60 Hz): see the module doc.
const RESIZE_WAIT: std::time::Duration = std::time::Duration::from_millis(16);

/// How long after a deadline the timer that keeps it fires
/// ([`Surface::keep_deadline`]): more than a frame, so while the window
/// shows the display link's frame always comes first.
const LATE: f64 = 0.05;

/// How long a test's app waits for the link's frame before one runs
/// without it ([`Surface::keep_deadline`]): a frame at 60 Hz.
const TEST_FRAME: f64 = 1.0 / 60.0;

/// The main-thread time one frame spends applying queued batches
/// ([`Surface::apply_queued`]): about half a refresh at 120 Hz, which
/// leaves the rest to input, animations and Core Animation's commit.
const FRAME_BATCHES: std::time::Duration = std::time::Duration::from_millis(4);

thread_local! {
    /// The surfaces of this (main) thread, by key: the sink wakes one by
    /// its key, as dispatched closures must be `Send`.
    static SURFACES: RefCell<FxHashMap<u64, Weak<Surface>>> = RefCell::default();
}

static NEXT_KEY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// The surface with `key`, if it still exists.
fn find(key: u64) -> Option<Rc<Surface>> {
    SURFACES.with(|s| s.borrow().get(&key).and_then(Weak::upgrade))
}

/// Sends messages to the main thread, waking the surface with `key` once.
#[derive(Clone)]
struct Outbox {
    key: u64,
    tx: Sender<Message>,
    /// A wake-up is on its way: no need for another.
    pending: Arc<AtomicBool>,
}

impl Outbox {
    fn send(&self, message: Message) -> bool {
        let _ = self.tx.send(message);
        if !self.pending.swap(true, Ordering::AcqRel) {
            let key = self.key;
            DispatchQueue::main().exec_async(move || {
                if let Some(surface) = find(key) {
                    surface.drain();
                }
            });
            true
        } else {
            false
        }
    }
}

/// Paints again, off the main thread, the texts that stay in sparse
/// atlases once no batch came for a while ([`crate::text::compact_rasters`]):
/// while batches come the engine thread moves them, but once the load
/// stops a few texts on screen would hold whole atlases.
#[derive(Clone)]
struct Compaction {
    outbox: Outbox,
    raster_scale: Arc<AtomicU64>,
    raster_state: Arc<Mutex<crate::text::RasterState>>,
    /// Whether a look is due, so that one is at a time.
    armed: Arc<AtomicBool>,
}

impl Compaction {
    /// After a batch: looks once the batches keep quiet, if an atlas is
    /// sparse.
    fn batch(&self, state: &crate::text::RasterState) {
        if let Some(delay) = state.compaction_due()
            && !self.armed.swap(true, Ordering::SeqCst)
        {
            self.after(delay);
        }
    }

    fn after(&self, delay: std::time::Duration) {
        let when =
            dispatch2::DispatchTime::NOW.time(delay.as_nanos().try_into().unwrap_or(i64::MAX));
        let queue = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
            dispatch2::DispatchQoS::Utility,
        ));
        let this = self.clone();
        if queue.after(when, move || this.due()).is_err() {
            // The next batch tries again.
            self.armed.store(false, Ordering::SeqCst);
        }
    }

    /// Moves what is due, and looks again while there is more, or once
    /// the batches keep quiet. The message leaves under the state's lock,
    /// so it comes before any batch painted after it.
    fn due(&self) {
        let mut state = self
            .raster_state
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        self.armed.store(false, Ordering::SeqCst);
        let delay = match state.compaction_due() {
            Some(delay) if delay.is_zero() => {
                let scale = f64::from_bits(self.raster_scale.load(Ordering::Relaxed));
                let rasters = crate::text::compact_rasters(scale, &mut state);
                if rasters.is_empty() {
                    return;
                }
                self.outbox.send(Message::Moved(rasters));
                // A pass moves a few dozen texts: the next goes on after a
                // frame, leaving the lock to the engine thread in between.
                std::time::Duration::from_millis(16)
            }
            Some(delay) => delay,
            None => return,
        };
        if !self.armed.swap(true, Ordering::SeqCst) {
            self.after(delay);
        }
    }
}

/// Forwards batches from the engine thread to the main thread.
struct Sink {
    outbox: Outbox,
    /// A performance monitor measures: batches carry when they were sent.
    perf: Arc<AtomicBool>,
    /// The directory `import()` chunks load from ([`AppOptions::chunks`]).
    chunks: Option<PathBuf>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    /// The backing scale of the surface's window (`f64` bits), which its
    /// texts are painted at ([`Surface::raster_scale`]).
    raster_scale: Arc<AtomicU64>,
    /// Live node sizes and layouts remembered across batches so updated
    /// texts without a new frame still paint off the main thread.
    raster_state: Arc<Mutex<crate::text::RasterState>>,
    compaction: Compaction,
    /// Latest main-thread scroll offsets (`(x, y)` in points; `NaN` when
    /// zoomed or unknown) shared with `Surface` so `prerender_into` can skip
    /// off-screen overscan texts without waiting for `MountItem` echoes.
    raster_scrolls: Arc<Mutex<FxHashMap<NodeId, (f32, f32)>>>,
}

impl Sink {
    fn send(&self, message: Message) {
        if self.outbox.send(message)
            && let Some(wake) = &self.wake
        {
            wake();
        }
    }
}

impl MountSink for Sink {
    fn submit(&self, batch: MountBatch) {
        // The texts are painted here, off the main thread, which then only
        // shows them: Core Animation would draw each in its commit.
        let scale = f64::from_bits(self.raster_scale.load(Ordering::Relaxed));
        let sent = self.perf.load(Ordering::Relaxed);
        {
            let mut state = self
                .raster_state
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            state.sync_scrolls(&self.raster_scrolls);
            crate::text::prerender_into(batch, scale, &mut state, |batch, rasters| {
                self.send(Message::Batch(batch, sent.then(Instant::now), rasters));
            });
            self.compaction.batch(&state);
        }
    }

    fn handled(&self, events: u64) {
        self.send(Message::Handled(events));
    }

    fn report_error(&self, message: &str) {
        self.send(Message::Error(message.to_owned()));
    }

    fn request_frame(&self) {
        self.send(Message::Frame);
    }

    fn hot_update_failed(&self) {
        self.send(Message::HotUpdateFailed);
    }

    fn run_on_main_thread(&self, task: MainThreadTask) {
        self.send(Message::Run(task));
    }

    fn resized(&self, size: Size<Points>) {
        self.send(Message::Resized(ROOT_ID, size));
    }

    fn root_resized(&self, id: NodeId, size: Size<Points>) {
        self.send(Message::Resized(id, size));
    }

    fn load_chunk(&self, id: &str) -> bool {
        if self.chunks.is_none() {
            return false;
        }
        self.send(Message::LoadChunk(id.to_owned()));
        true
    }
}

define_class!(
    /// The display link's target: ticks the surface with its key.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = u64]
    #[name = "NshTicker"]
    struct Ticker;

    unsafe impl NSObjectProtocol for Ticker {}

    impl Ticker {
        #[unsafe(method(tick:))]
        fn tick(&self, link: &CADisplayLink) {
            match find(*self.ivars()) {
                Some(surface) => surface.ticked(link),
                None => link.invalidate(),
            }
        }
    }
);

/// The surface's display link and the root view it was made from: the
/// root of the window it follows ([`crate::window::link_root`]), the
/// surface's own for the main window.
struct DisplayLink {
    link: Retained<CADisplayLink>,
    root: NshView,
}

/// Called when the app reports a fatal error (development hosts show it).
pub(crate) type ErrorHandler = Box<dyn Fn(&str)>;

/// Turns the performance monitor on or off.
type PerfToggle = Box<dyn Fn(bool)>;
type PerfMode = Box<dyn Fn(nsh_core::FpsMode)>;

/// One engine and its views.
pub(crate) struct Surface {
    key: u64,
    pub(crate) mtm: MainThreadMarker,
    /// The root view (node [`ROOT_ID`]): the surface's view.
    pub(crate) root: NshView,
    /// Views by node id, and what mounting needs between items.
    pub(crate) mounter: RefCell<Mounter>,
    /// The mounter's view table while it applies a scroll item
    /// ([`Mounter::lend_views`]): the mounter is borrowed then, and the
    /// scroll view looks up its sticky cells here.
    pub(crate) lent_views: RefCell<Option<FxHashMap<NodeId, NshView>>>,
    /// How many times a sticky cell was looked up by walking the scroll
    /// view's subtree, with no view table at hand: a test hook
    /// ([`crate::AppView::sticky_cell_walks`]).
    #[cfg(feature = "dev")]
    pub(crate) cell_walks: Cell<usize>,
    /// The native animation graph.
    pub(crate) anim: RefCell<UiAnimation>,
    /// Stacks, screens and modals.
    pub(crate) nav: RefCell<crate::navigation::Nav>,
    /// The app's own windows (`Window.open`), by the dialog root each
    /// shows ([`crate::window`]).
    pub(crate) windows: RefCell<rustc_hash::FxHashMap<NodeId, crate::window::AppWindow>>,
    /// Pointer input state ([`crate::input`]).
    pub(crate) input: crate::input::Input,
    /// The text selection ([`crate::text::Selected`]).
    pub(crate) selection: crate::text::Selected,
    engine: RefCell<Option<Engine>>,
    generation: Cell<u64>,
    pub(crate) capture_revision: Cell<u64>,
    pub(crate) focus_generation: Cell<u64>,
    events_handled: Cell<u64>,
    pub(crate) input_paused: Cell<bool>,
    pub(crate) blurring_for_pause: Cell<bool>,
    pub(crate) paused_focus: RefCell<Option<NodeId>>,
    pub(crate) pending_drops: Cell<usize>,
    pending_drop_waiter: RefCell<Option<Box<dyn FnOnce() + Send>>>,
    pub(crate) terminal: Cell<bool>,
    pub(crate) terminal_scale: Cell<f32>,
    pub(crate) terminal_clipboard: RefCell<TerminalClipboard>,
    pub(crate) terminal_quit: Cell<bool>,
    pub(crate) terminal_wake: RefCell<Option<Arc<dyn Fn() + Send + Sync>>>,
    control: RefCell<Option<EngineControl>>,
    rx: RefCell<Option<Receiver<Message>>>,
    outbox: RefCell<Option<Outbox>>,
    /// The environment the engine was last told about.
    pub(crate) environment: Cell<Environment>,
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
    /// The directory `import()` chunks load from ([`crate::AppOptions::chunks`]).
    pub(crate) chunks: RefCell<Option<PathBuf>>,
    /// The embedding app's locale and text size, standing in for the
    /// system's ([`crate::AppView::set_locale`], `set_font_scale`).
    pub(crate) host_environment: Cell<nsh_core::platform::HostEnvironment>,
    /// The embedding app's theme overrides
    /// ([`crate::AppView::set_theme_overrides`]): sent to every engine the
    /// surface starts, before its first frame.
    pub(crate) host_tokens: RefCell<Option<nsh_engine::Tokens>>,
    /// Links that came before the engine started (the one that launched
    /// the app): sent before the app's code runs, so its first
    /// `UrlScheme.url()` reads them.
    pub(crate) launch_links: RefCell<Vec<String>>,
    /// The app's address given to the system ([`crate::AppOptions::handoff`]):
    /// `None` while the app has not opted in.
    pub(crate) handoff: RefCell<Option<nsh_platform_apple::handoff::Activity>>,
    /// JS asked for a display frame.
    js_frame: Cell<bool>,
    /// Batches that arrived while animations run, and what came after
    /// them, applied at the start of the next frames
    /// ([`Surface::apply_queued`]).
    queued: RefCell<VecDeque<Message>>,
    /// Frame callbacks of the platform's own animations (scroll glides,
    /// transitions), called on every frame until they are done, each with
    /// its deadline ([`Next::At`]; a new one's is when it was added).
    frame_callbacks: RefCell<Vec<(FrameCallback, Option<f64>)>>,
    /// How many of the frame callbacks are background work, not motion
    /// ([`Surface::add_background_callback`]): what [`Surface::moving`]
    /// does not count.
    background_frames: Cell<usize>,
    /// How many of the frame callbacks only free views a batch deleted
    /// ([`Surface::add_release_callback`]): what
    /// [`Surface::defers_batches`] does not count.
    release_frames: Cell<usize>,
    /// Image views waiting for the next frame to load at their natural
    /// size ([`crate::image::SizeWait`]), one a view: counted like a frame
    /// callback while one still waits ([`Surface::size_waiting`]).
    size_waits: RefCell<Vec<crate::image::SizeWait>>,
    /// How many frame callbacks the frame running now took
    /// ([`Surface::tick`]), which [`Surface::moving`] counts while they run.
    ticking: Cell<usize>,
    /// How many of the frame callbacks have only cosmetic work left (a
    /// scroll indicator fading out, keyframes repeating forever): what
    /// [`Surface::moving`] and [`Surface::animating`] do not count.
    cosmetic_frames: Cell<usize>,
    /// The model of the app the agent's steps see: a test session's (`nsh
    /// test --target`), or a development session's (`nsh test --attach`).
    #[cfg(feature = "dev")]
    test_model: RefCell<Option<std::sync::Arc<nsh_testing::agent::Model>>>,
    /// Whether a test drives the app (`nsh test --target`), not only an
    /// attached session's steps ([`Surface::testing`]).
    #[cfg(feature = "dev")]
    testing: Cell<bool>,
    /// How far the animation clock is from `CACurrentMediaTime`: what the
    /// test's holds of the app's clock left on it, in seconds
    /// ([`Surface::clock`]).
    #[cfg(feature = "dev")]
    held_by: Cell<f64>,
    /// The display link, once something wanted frames, and the root it
    /// was made from (it is made again from another window's:
    /// [`Surface::follow_windows`]).
    link: RefCell<Option<DisplayLink>>,
    /// The rate the display link was last asked for
    /// ([`Surface::frame_rate`]; `None`: the screen's highest).
    link_rate: Cell<Option<f32>>,
    /// The highest refresh rate of the screen the display link was last
    /// asked on ([`Surface::frame_rate_range`]), in Hz; `0` before any.
    link_screen_max: Cell<f32>,
    /// The frame callbacks that asked for a rate in the last frame
    /// ([`Surface::cap_frame`]): how many, and the highest rate.
    capped_frames: Cell<(usize, f32)>,
    /// The performance monitor ([`Surface::set_perf_monitor`]), and whether
    /// there is one (for the sink, on the engine thread).
    perf: RefCell<Option<Arc<PerfMonitor>>>,
    perf_on: Arc<AtomicBool>,
    /// The backing scale of its window (`f64` bits; its environment's
    /// pixel ratio until it has one), for the sink, on the engine thread,
    /// which paints the texts of a batch at it ([`crate::text::prerender_into`]).
    raster_scale: Arc<AtomicU64>,
    /// The environment's pixel ratio, for the text engine, which puts
    /// baselines on its device pixels. Set before the core hears of a new
    /// one: the core then prepares every text again.
    text_scale: DeviceScale,
    /// Live scroll offsets shared with [`Sink`] for off-screen text culling.
    raster_scrolls: Arc<Mutex<FxHashMap<NodeId, (f32, f32)>>>,
    /// Shows or hides the view's performance monitor
    /// (`setFpsEnabled`): set by its [`crate::AppView`],
    /// which owns the panel.
    pub(crate) perf_toggle: RefCell<Option<PerfToggle>>,
    /// How the view's performance monitor shows (`setFpsMode`): set by its
    /// [`crate::AppView`].
    pub(crate) perf_mode: RefCell<Option<PerfMode>>,
    /// When the last frame ran, on the animation clock ([`Surface::clock`]).
    last_tick: Cell<f64>,
    /// The frame running now is a display frame, not a deadline's step
    /// without one ([`Surface::display_frame`]).
    drawn: Cell<bool>,
    /// A batch is being applied ([`Surface::apply`]). An item can run a
    /// nested run loop (AppKit animates the `zoom:` a window's
    /// `SetMode(Maximized)` asks for, #3175), in which the display link,
    /// deadline timers and the engine's wake-ups fire again: they must
    /// not apply another batch in the middle of this one.
    applying: Cell<bool>,
    /// The engine's wake-up came while a batch was being applied: its
    /// messages are drained once the batch is done ([`Surface::drain`]).
    drain_after_apply: Cell<bool>,
    /// The deadline the timer scheduled waits for
    /// ([`Surface::keep_deadline`]).
    keeper: Cell<Option<f64>>,
    /// The engine missed the deadline of a resize ([`RESIZE_WAIT`]): later
    /// resizes do not wait until it reports one done.
    resize_late: Cell<bool>,
    /// The move count ([`crate::sight::moves`]) the last revisit started
    /// at: frames revisit only when it moved ([`Surface::tick`]).
    revisited: Cell<u64>,
    /// An input's pad was hosted above its transforms at the last
    /// [`crate::text_input::sync`]: it follows them every frame, as nothing
    /// else tells it they moved ([`Surface::tick`]).
    pub(crate) inputs_lifted: Cell<bool>,
    /// Animated values were written since the last tick: a gesture (pan,
    /// pinch) writes its bound values from the event, with no batch,
    /// animation or frame callback, and can put a transform above an input.
    values_written: Cell<bool>,
    /// Frame callbacks this tick that move no input relative to its
    /// window's geometry ([`Surface::leaves_inputs`]).
    calls_leaving_inputs: Cell<usize>,
    /// Test hooks: how many times animations were written and inputs synced.
    #[cfg(test)]
    pub(crate) animation_writes: Cell<usize>,
    #[cfg(test)]
    pub(crate) input_syncs: Cell<usize>,
    /// Views resized since the last pass ([`Surface::draw_when_shown`]).
    resized: RefCell<Vec<NshView>>,
    /// The background set under the root ([`crate::system`]).
    pub(crate) background: Cell<Option<nsh_core::Color>>,
    /// The surface fills the standalone runner's window ([`crate::run_app`]),
    /// not a view of a host app.
    pub(crate) standalone: Cell<bool>,
    /// The overlays shown beyond their windows, in panels of their own
    /// ([`crate::popup`]).
    pub(crate) popups: crate::popup::Popups,
    /// An embedded AppView opts out of painting a surface background
    /// ([`crate::AppOptions::transparent`]). Standalone windows instead
    /// track their live transparency in `main_window`.
    pub(crate) transparent: Cell<bool>,
    on_error: RefCell<Option<ErrorHandler>>,
    on_hot_update_failed: RefCell<Option<Box<dyn Fn()>>>,
    /// Where `asset:/` image URIs resolve ([`crate::image::set_asset_base`]).
    pub(crate) asset_base: RefCell<Option<crate::image::AssetBase>>,
    /// The reader of `asset:/` image URIs bound to the running load, over
    /// [`Self::asset_base`] ([`crate::AppView::load_with_config`]).
    pub(crate) image_assets: RefCell<crate::image::AssetSource>,
    /// The engine's sounds and players ([`crate::audio`]).
    pub(crate) audio: crate::audio::Speaker,
    /// Now Playing info and remote commands ([`crate::media_session`]).
    pub(crate) media_session: crate::media_session::Session,
    /// The disk cache of downloaded images ([`crate::image::set_disk_cache`]).
    pub(crate) image_cache: RefCell<Option<nsh_core::image::DiskCache>>,
    /// The roots the app's `<Image>` files are read under
    /// ([`nsh_engine::Engine::media_files`]).
    pub(crate) media_files: RefCell<Arc<nsh_core::access::MediaFiles>>,
    /// The window's chrome: title bar, menus ([`crate::chrome`]).
    pub(crate) chrome: crate::chrome::Chrome,
    /// What is held of the main window: its policies, title bar and look
    /// ([`crate::window`]).
    pub(crate) main_window: crate::window::Held,
    /// Window requests waiting for a main queue turn outside the batches,
    /// in the order asked ([`crate::window`]).
    pub(crate) window_requests: RefCell<VecDeque<(NodeId, nsh_core::desktop::WindowRequest)>>,
    /// The window observed for its bounds ([`crate::window_state`]).
    pub(crate) window: crate::window_state::Watch,
    /// Videos, web views and registered native components.
    pub(crate) native: crate::native::NativeState,
    /// The app's keyboard shortcuts ([`crate::keymap`]).
    pub(crate) keymap: crate::keymap::KeymapState,
    /// Raw keys of focused custom views ([`crate::keyboard`]).
    pub(crate) keyboard: crate::keyboard::KeyboardState,
    pub(crate) file_drop: crate::file_drop::State,
    /// The GPU device and the shader views rendering ([`crate::shader`]).
    pub(crate) shaders: crate::shader::Shaders,
    /// The GPU views ([`crate::gpu_view`]).
    pub(crate) gpu: RefCell<crate::gpu_view::SurfaceGpu>,
}

/// A per-frame callback ([`Surface::add_frame_callback`]): gets the frame
/// time in seconds, returns what it has left.
pub(crate) type FrameCallback = Box<dyn FnMut(&Rc<Surface>, f64) -> Next>;

/// What a frame callback has left after a frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Next {
    /// Nothing: it is not called again.
    Done,
    /// Drawing only (a shader, a scroll indicator's fade): the next frame,
    /// when there is one.
    Frame,
    /// Something that changes the app's state ends at this time (seconds,
    /// the frames' clock: a view detached, an event sent): it is called by
    /// then even while no frames are drawn ([`Surface::keep_deadline`]),
    /// and on every frame until then.
    At(f64),
}

impl From<bool> for Next {
    /// Whether it wants the next frame, for drawing only.
    fn from(more: bool) -> Self {
        if more { Next::Frame } else { Next::Done }
    }
}

#[derive(Default)]
pub(crate) struct TerminalClipboard {
    pub(crate) text: Option<String>,
    pub(crate) pending: Option<String>,
}

impl Surface {
    /// A surface with no app yet, not registered for the event monitors.
    fn detached(mtm: MainThreadMarker, environment: Environment) -> Rc<Surface> {
        let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
        let root = NshView::new(mtm, ROOT_ID, nsh_core::ViewKind::View);
        let surface = Rc::new(Surface {
            key,
            mtm,
            root: root.clone(),
            mounter: RefCell::new(Mounter::new(root.clone())),
            lent_views: RefCell::new(None),
            #[cfg(feature = "dev")]
            cell_walks: Cell::new(0),
            anim: RefCell::new(UiAnimation::default()),
            nav: RefCell::default(),
            windows: RefCell::default(),
            input: Default::default(),
            selection: Default::default(),
            engine: RefCell::new(None),
            generation: Cell::new(0),
            capture_revision: Cell::new(0),
            focus_generation: Cell::new(0),
            events_handled: Cell::new(0),
            input_paused: Cell::new(false),
            blurring_for_pause: Cell::new(false),
            paused_focus: RefCell::new(None),
            pending_drops: Cell::new(0),
            pending_drop_waiter: RefCell::new(None),
            terminal: Cell::new(false),
            terminal_scale: Cell::new(1.0),
            terminal_clipboard: RefCell::default(),
            terminal_quit: Cell::new(false),
            terminal_wake: RefCell::new(None),
            control: RefCell::new(None),
            rx: RefCell::new(None),
            outbox: RefCell::new(None),
            environment: Cell::new(environment),
            appearance: Cell::default(),
            appearance_set: Cell::new(false),
            host_dark: Cell::new(None),
            chunks: RefCell::new(None),
            host_environment: Cell::default(),
            host_tokens: RefCell::new(None),
            launch_links: RefCell::new(Vec::new()),
            handoff: RefCell::new(None),
            js_frame: Cell::new(false),
            queued: RefCell::default(),
            frame_callbacks: RefCell::default(),
            background_frames: Cell::new(0),
            release_frames: Cell::new(0),
            size_waits: RefCell::default(),
            ticking: Cell::new(0),
            cosmetic_frames: Cell::new(0),
            #[cfg(feature = "dev")]
            test_model: RefCell::default(),
            #[cfg(feature = "dev")]
            testing: Cell::new(false),
            #[cfg(feature = "dev")]
            held_by: Cell::new(0.0),
            link: RefCell::new(None),
            link_rate: Cell::new(None),
            link_screen_max: Cell::new(0.0),
            capped_frames: Cell::new((0, 0.0)),
            perf: RefCell::new(None),
            perf_on: Arc::new(AtomicBool::new(false)),
            raster_scale: Arc::new(AtomicU64::new(f64::from(environment.pixel_ratio).to_bits())),
            text_scale: DeviceScale::default(),
            raster_scrolls: Arc::new(Mutex::new(FxHashMap::default())),
            perf_toggle: RefCell::new(None),
            perf_mode: RefCell::new(None),
            last_tick: Cell::new(0.0),
            drawn: Cell::new(false),
            applying: Cell::new(false),
            drain_after_apply: Cell::new(false),
            keeper: Cell::new(None),
            resize_late: Cell::new(false),
            revisited: Cell::new(0),
            inputs_lifted: Cell::new(true),
            values_written: Cell::new(false),
            calls_leaving_inputs: Cell::new(0),
            #[cfg(test)]
            animation_writes: Cell::new(0),
            #[cfg(test)]
            input_syncs: Cell::new(0),
            resized: RefCell::default(),
            background: Cell::new(None),
            standalone: Cell::new(false),
            popups: Default::default(),
            transparent: Cell::new(false),
            on_error: RefCell::new(None),
            on_hot_update_failed: RefCell::new(None),
            asset_base: RefCell::new(None),
            image_assets: RefCell::default(),
            audio: Default::default(),
            media_session: Default::default(),
            image_cache: RefCell::new(None),
            media_files: RefCell::default(),
            native: Default::default(),
            keymap: Default::default(),
            keyboard: Default::default(),
            file_drop: Default::default(),
            chrome: Default::default(),
            main_window: Default::default(),
            window_requests: RefCell::default(),
            window: Default::default(),
            shaders: Default::default(),
            gpu: Default::default(),
        });
        root.set_surface(Rc::downgrade(&surface));
        surface
    }

    /// A surface with no app yet.
    pub(crate) fn new(mtm: MainThreadMarker, environment: Environment) -> Rc<Surface> {
        let surface = Self::detached(mtm, environment);
        SURFACES.with(|s| s.borrow_mut().insert(surface.key, Rc::downgrade(&surface)));
        // CoreText's first use loads fonts and caches (tens of
        // milliseconds): done off the main thread before the first text.
        static PREWARM: std::sync::Once = std::sync::Once::new();
        PREWARM.call_once(|| {
            std::thread::spawn(crate::text::prewarm);
        });
        crate::keyboard::install(&surface);
        crate::input::install(&surface);
        surface
    }

    /// A surface without the process-wide event monitors, for unit tests
    /// that mount views without starting AppKit.
    #[cfg(test)]
    pub(crate) fn detached_for_tests(
        mtm: MainThreadMarker,
        environment: Environment,
    ) -> Rc<Surface> {
        Self::detached(mtm, environment)
    }

    /// The surface's key ([`Surface::with_key`]).
    pub(crate) fn key(&self) -> u64 {
        self.key
    }

    /// The surface with `key`, for callbacks that must be `Send`.
    pub(crate) fn with_key(key: u64) -> Option<Rc<Surface>> {
        find(key)
    }

    /// Records the latest scroll offset of scroll container `id` for off-thread
    /// text raster culling (`None` when zoomed so culling stays conservative).
    pub(crate) fn set_raster_scroll(&self, id: NodeId, offset: Option<(f32, f32)>) {
        let mut scrolls = self
            .raster_scrolls
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        scrolls.insert(id, offset.unwrap_or((f32::NAN, f32::NAN)));
    }

    /// Starts `config`'s app, replacing what ran.
    pub(crate) fn start(self: &Rc<Self>, mut config: EngineConfig) {
        self.stop();
        let mut env = self.environment.get();
        // The app that ran may have left an appearance it forced, which is a
        // launch value to the one that starts.
        if self.appearance_set.replace(false) {
            env.color_scheme = self.appearance.get().resolve(env.color_scheme);
            self.environment.set(env);
        }
        config.viewport = Size::new(env.window.width, env.window.height);
        config.environment = env;
        self.text_scale.set(f64::from(env.pixel_ratio));
        // A test session's app: the test's storage, network and trace.
        #[cfg(feature = "dev")]
        if let Some(model) = &*self.test_model.borrow() {
            model.set_up_engine(&mut config);
        }
        let (tx, rx) = crossbeam_channel::unbounded();
        self.raster_scrolls
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clear();
        let outbox = Outbox {
            key: self.key,
            tx,
            pending: Arc::default(),
        };
        let raster_state = Arc::new(Mutex::default());
        let sink = Sink {
            outbox: outbox.clone(),
            perf: self.perf_on.clone(),
            chunks: self.chunks.borrow().clone(),
            wake: self.terminal_wake.borrow().clone(),
            raster_scale: self.raster_scale.clone(),
            raster_state: raster_state.clone(),
            raster_scrolls: self.raster_scrolls.clone(),
            compaction: Compaction {
                outbox: outbox.clone(),
                raster_scale: self.raster_scale.clone(),
                raster_state,
                armed: Arc::default(),
            },
        };
        *self.rx.borrow_mut() = Some(rx);
        *self.outbox.borrow_mut() = Some(outbox);
        // The embedding app's theme overrides are in the first frame.
        let tokens = self.host_tokens.borrow().clone();
        // The displays are there as the app first renders.
        let displays = crate::window_state::displays(self.mtm);
        let links = std::mem::take(&mut *self.launch_links.borrow_mut());
        let setup = |control: &EngineControl| {
            if tokens.is_some() {
                control.set_tokens(tokens);
            }
            control.set_displays(displays);
            for url in links {
                control.dispatch_event(
                    nsh_core::ROOT_ID,
                    nsh_core::EventKind::UrlScheme,
                    nsh_core::EventPayload::Map(vec![(
                        nsh_core::url_scheme::URL,
                        nsh_core::PayloadValue::Str(url),
                    )]),
                );
            }
        };
        // Remote images download with NSURLSession.
        crate::image::install_transport();
        // A standalone app's engine panic has to end the process on the main
        // thread. Quit and Dock reopen both used to run on `nsh-engine`, so a
        // dead thread left a Dock icon that could not open a window. An
        // embedded view does not install the hook, so the host process stays.
        if self.standalone.get() {
            config.__on_engine_panic(|| {
                crate::app::engine_thread_lost();
            });
        }
        let scale = self.text_scale.clone();
        match Engine::start_with(config, || CoreTextEngine::on_screen(scale), sink, setup) {
            Ok(engine) => {
                // The app's downloaded images go through its disk cache.
                crate::image::set_disk_cache(self, engine.image_cache());
                *self.media_files.borrow_mut() = engine.media_files();
                // The test moves its clock through the engine.
                #[cfg(feature = "dev")]
                if let Some(model) = &*self.test_model.borrow() {
                    model.engine_started(engine.control());
                }
                if let Some(monitor) = &*self.perf.borrow() {
                    engine.control().set_perf_monitor(Some(monitor.clone()));
                }
                *self.control.borrow_mut() = Some(engine.control());
                *self.engine.borrow_mut() = Some(engine);
            }
            Err(err) => {
                let error = format!("cannot start the engine: {err}");
                log::error!("{error}");
                if let Some(handler) = &*self.on_error.borrow() {
                    handler(&error);
                }
            }
        }
    }

    /// Stops the app and removes its views.
    pub(crate) fn stop(&self) {
        crate::pointer_lock::unlock_surface(self);
        self.generation.set(self.generation.get().wrapping_add(1));
        self.blurring_for_pause.set(false);
        self.paused_focus.borrow_mut().take();
        self.pending_drops.set(0);
        if let Some(waiter) = self.pending_drop_waiter.borrow_mut().take() {
            DispatchQueue::main().exec_async(waiter);
        }
        // The confirmation and policy belong to the engine being replaced,
        // not its successor. Approval takes the request before stopping.
        crate::app::set_quit_request_options(self.key, Default::default());
        self.chrome.asks_quit.set(false);
        // Dropping the engine joins its thread.
        self.control.borrow_mut().take();
        self.engine.borrow_mut().take();
        self.rx.borrow_mut().take();
        self.events_handled.set(0);
        crate::text_input::stopped(self);
        self.outbox.borrow_mut().take();
        self.mounter.borrow_mut().clear();
        self.native.clear();
        crate::system::clear(self);
        self.media_session.clear();
        crate::panels::close(self);
        *self.anim.borrow_mut() = UiAnimation::default();
        self.nav.borrow_mut().reset();
        crate::window::close_all(self);
        crate::input::reset(self);
        crate::keymap::clear(self);
        crate::keyboard::reset(self);
        crate::tray::release(self.key);
        crate::dock::release(self.key);
        crate::global_shortcut::release(self.key);
        // The menu bar's ids are the stopped engine's.
        self.chrome.remove_menu(self.mtm);
        self.js_frame.set(false);
        self.queued.borrow_mut().clear();
        self.resize_late.set(false);
        self.frame_callbacks.borrow_mut().clear();
        self.background_frames.set(0);
        self.release_frames.set(0);
        self.size_waits.borrow_mut().clear();
        self.cosmetic_frames.set(0);
        crate::shader::clear(self);
        crate::gpu_view::clear(self);
    }

    #[cfg(feature = "terminal")]
    pub(crate) fn running(&self) -> bool {
        self.control.borrow().is_some()
    }

    pub(crate) fn events_sent(&self) -> u64 {
        self.control
            .borrow()
            .as_ref()
            .map_or(0, EngineControl::events_sent)
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation.get()
    }

    pub(crate) fn wake_drop_waiter(&self) {
        if self.pending_drops.get() == 0
            && let Some(waiter) = self.pending_drop_waiter.borrow_mut().take()
        {
            DispatchQueue::main().exec_async(waiter);
        }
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
        let sent_before = control.events_sent();
        control.advance_clock(Duration::ZERO, move || {
            DispatchQueue::main().exec_async(move || {
                let Some(surface) =
                    Self::with_key(key).filter(|surface| surface.generation.get() == generation)
                else {
                    done(Err("the UI engine changed while pausing input".into()));
                    return;
                };
                surface.drain();
                if surface.pending_drops.get() > 0 {
                    *surface.pending_drop_waiter.borrow_mut() = Some(Box::new(move || {
                        let Some(surface) = Self::with_key(key)
                            .filter(|surface| surface.generation.get() == generation)
                        else {
                            done(Err("the UI engine changed while pausing input".into()));
                            return;
                        };
                        Self::step_input_barrier(&surface, generation, blurred, done);
                    }));
                    return;
                }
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
                    *surface.paused_focus.borrow_mut() = crate::text_input::focused_id(&surface);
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

    /// Calls `f` with the engine's control, if an app runs.
    pub(crate) fn control(&self, f: impl FnOnce(&EngineControl)) {
        if let Some(control) = &*self.control.borrow() {
            f(control);
        }
    }

    /// The engine thread is still reading input. False when it panicked or
    /// has already returned: do not deliver quit or reopen onto it.
    pub(crate) fn engine_running(&self) -> bool {
        self.engine
            .borrow()
            .as_ref()
            .is_some_and(|engine| engine.__reading_input())
    }

    /// A handle to the engine's events that stays usable after this surface
    /// is gone: a download's stop confirmation must reach the core after
    /// the view is released.
    pub(crate) fn event_control(&self) -> Option<EngineControl> {
        self.control.borrow().clone()
    }

    /// Sends an event to JS.
    pub(crate) fn event(&self, id: NodeId, kind: EventKind, payload: EventPayload) {
        self.control(|c| {
            c.dispatch_event(id, kind, payload);
        });
    }

    /// A fixed-height input gets no new frame. Follow the edit's batches
    /// through the same channel so the reveal waits behind them during animations too.
    pub(crate) fn reveal_after_edit(&self, id: NodeId, count: u32) {
        if let Some(outbox) = self.outbox.borrow().clone() {
            self.control(|c| {
                c.flush(move |_| {
                    outbox.send(Message::RevealCaret(id, count));
                })
            });
        }
    }

    /// Shows fatal app errors with `f` (development, terminal, and `<PluginSurface>` hosts).
    pub(crate) fn set_error_handler(&self, f: ErrorHandler) {
        *self.on_error.borrow_mut() = Some(f);
    }

    /// Runs `f` when a hot update could not be applied in place.
    #[cfg(feature = "dev")]
    pub(crate) fn set_hot_update_failed(&self, f: impl Fn() + 'static) {
        *self.on_hot_update_failed.borrow_mut() = Some(Box::new(f));
    }

    /// Updates the environment and tells the engine.
    pub(crate) fn set_environment(&self, mut environment: Environment) {
        // The embedding app's settings over the system's.
        self.host_environment.get().apply(&mut environment);
        self.set_raster_scale(f64::from(environment.pixel_ratio));
        self.text_scale.set(f64::from(environment.pixel_ratio));
        if self.environment.replace(environment) != environment {
            self.control(|c| c.set_environment(environment));
            crate::native::sync_plugin_environment(self, environment);
            crate::system::environment_applied(self);
        }
    }

    /// The scale the engine thread paints texts at: its window's backing
    /// scale. A text painted at another (the first batch on a 1x screen)
    /// draws on the main thread as before.
    fn set_raster_scale(&self, scale: f64) {
        if scale.is_finite() && scale > 0.0 {
            self.raster_scale.store(scale.to_bits(), Ordering::Relaxed);
        }
    }

    /// Tells the engine the window size and scale the app sees
    /// (`windowSize()`, `pixelRatio()`, the size classes): its primary
    /// window's ([`crate::window::primary`]), as the user resizes or moves
    /// it, else this surface's (an embedded view, or a host whose app shows
    /// no window). The desktop host's own window never shows: reporting it
    /// would lay the app out for a window nobody sees.
    pub(crate) fn window_environment(&self) {
        let (size, scale) = crate::window::primary(self).unwrap_or_else(|| {
            let root = self.root.ns();
            let scale = root
                .window()
                .map_or(self.environment.get().pixel_ratio, |w| {
                    w.backingScaleFactor() as f32
                });
            (self.root.state().frame.size, scale)
        });
        let mut env = self.environment.get();
        if env.window == size && env.pixel_ratio == scale {
            return;
        }
        if env.pixel_ratio != scale {
            self.set_raster_scale(f64::from(scale));
            self.text_scale.set(f64::from(scale));
        }
        env.window = size;
        env.pixel_ratio = scale;
        // Only the size and scale: the appearance stays as it was applied,
        // which a live resize would otherwise apply again on every step.
        self.environment.set(env);
        self.control(|c| c.set_environment(env));
    }

    /// The root view got a new size (the window's content area): the
    /// layout at that size is applied before this returns, unless the
    /// engine takes longer than [`RESIZE_WAIT`] (see the module doc).
    pub(crate) fn resized(self: &Rc<Self>, width: f32, height: f32) {
        {
            let mut s = self.root.state_mut();
            if s.frame.size.width.0 == width && s.frame.size.height.0 == height {
                return;
            }
            s.frame.size.width.0 = width;
            s.frame.size.height.0 = height;
        }
        crate::shader::root_resized(self, &self.root);
        self.control(|c| c.resize(Size::new(Points(width), Points(height))));
        self.window_environment();
        crate::navigation::surface_resized(self, width, height);
        // Full screen and the window's size change the title bar's area.
        crate::chrome::update_area(self);
        self.await_layout(ROOT_ID, Size::new(Points(width), Points(height)));
    }

    /// Waits for the engine's layout of root `id` at `size` and applies
    /// what it sent meanwhile: the app's root ([`Surface::resized`]) or a
    /// window of the app's own ([`crate::window::resized`]). Not while
    /// batches are being applied or the windows are borrowed: a resize
    /// from there would apply batches inside them.
    pub(crate) fn await_layout(self: &Rc<Self>, id: NodeId, size: Size<Points>) {
        if self.mounter.try_borrow_mut().is_err() || self.windows.try_borrow_mut().is_err() {
            return;
        }
        let Some(rx) = self.rx.borrow().clone() else {
            return;
        };
        if self.control.borrow().is_none() {
            return;
        }
        // An engine behind is not waited for, but what it finished since
        // the last step is applied now: in AppKit's animated resizes the
        // main queue does not drain, and a missed deadline left the content
        // at that step's size until the animation ended (#4353).
        let late = self.resize_late.get();
        let deadline = Instant::now() + RESIZE_WAIT;
        let monitor = self.perf.borrow().clone();
        let mut applied = false;
        // Measured as main-thread work: the wait is part of the frame.
        self.measure(true, || {
            quiet(|| {
                // What waited for a frame comes before the new layout:
                // one at a time, as in [`Surface::drain`], for a nested
                // pass takes what follows.
                loop {
                    let Some(message) = self.queued.borrow_mut().pop_front() else {
                        break;
                    };
                    applied |= self.handle(message, monitor.as_deref());
                }
                let mut done = false;
                while !done {
                    let message = match late {
                        true => rx.try_recv().ok(),
                        false => rx.recv_deadline(deadline).ok(),
                    };
                    let Some(message) = message else {
                        break;
                    };
                    done = matches!(message, Message::Resized(i, s) if i == id && s == size);
                    applied |= self.handle(message, monitor.as_deref());
                }
                // Only the layout at this size catches the engine up: one
                // of an earlier step, applied above, does not.
                if !done {
                    self.resize_late.set(true);
                }
                // The new size changes what can be seen even when the
                // layout at it sends nothing (a static tree in a root that
                // grew): views put off at the old size may show now, and an
                // idle surface has no frame to revisit them at (#6957).
                if applied || self.needs_revisit() {
                    if applied {
                        self.write_animations();
                    }
                    self.revisit();
                    crate::text_input::sync(self);
                }
            })
        });
        if applied {
            self.ensure_ticking();
        }
    }

    /// Measures this surface's frames and commits into `monitor` from now
    /// on (`None`: stops). While one measures, the display link runs on
    /// every refresh (it closes the frames).
    pub(crate) fn set_perf_monitor(self: &Rc<Self>, monitor: Option<Arc<PerfMonitor>>) {
        self.perf_on.store(monitor.is_some(), Ordering::Relaxed);
        self.control(|c| c.set_perf_monitor(monitor.clone()));
        *self.perf.borrow_mut() = monitor;
        self.ensure_ticking();
    }

    /// Runs `f`, main-thread work on the surface, and adds its time to the
    /// current frame of the performance monitor, if one measures; `dirty`:
    /// it changes what the screen shows.
    pub(crate) fn measure<R>(&self, dirty: bool, f: impl FnOnce() -> R) -> R {
        let Some(monitor) = self.perf.borrow().clone() else {
            return f();
        };
        let start = Instant::now();
        let r = f();
        monitor.record_work(start.elapsed(), dirty);
        r
    }

    /// Handles what the engine sent. While animations run (see the module
    /// doc), batches wait for the next frame ([`Surface::apply_queued`]).
    pub(crate) fn drain(self: &Rc<Self>) {
        // Woken in a nested run loop while a batch is applied: what the
        // engine sent stays in the channel, in order, until it is done.
        if self.applying.get() {
            self.drain_after_apply.set(true);
            return;
        }
        let monitor = self.perf.borrow().clone();
        let start = monitor.as_ref().map(|_| Instant::now());
        if let Some(outbox) = &*self.outbox.borrow() {
            outbox.pending.store(false, Ordering::Release);
        }
        let Some(rx) = self.rx.borrow().clone() else {
            return;
        };
        let mut applied = false;
        quiet(|| {
            // Taken one at a time, never collected first: applying one may
            // wait for a layout in a nested pass that reads what follows
            // (a window AppKit resizes as it shows, [`Surface::await_layout`],
            // #4389), and what this pass would then apply after it is older
            // than what it already applied. What came by the start is all
            // this pass takes, so a busy engine cannot hold it.
            for _ in 0..rx.len() {
                let Ok(message) = rx.try_recv() else {
                    break;
                };
                // A batch waits while the platform's own animations run;
                // whatever follows a waiting batch waits behind it, which
                // keeps the order (a frame request only sets a flag).
                let wait = match message {
                    Message::Batch(..) => self.defers_batches(),
                    Message::Frame => false,
                    _ => !self.queued.borrow().is_empty(),
                };
                if wait {
                    let mut queued = self.queued.borrow_mut();
                    if let Message::Batch(_, _, rasters) = &message {
                        supersede(&mut queued, rasters);
                    }
                    queued.push_back(message);
                    continue;
                }
                applied |= self.handle(message, monitor.as_deref());
            }
            if applied {
                self.write_animations();
                self.revisit();
            }
        });
        if let (Some(monitor), Some(start)) = (monitor, start) {
            // Core Animation's commit (drawing what changed) included.
            let cost = start.elapsed();
            monitor.record_work(cost, applied);
            if applied {
                crate::fps::drained(cost);
            }
        }
        // The frames may carry no animation, but a pad hosted above its
        // input's transforms follows what the batch moved or scaled.
        if applied || self.inputs_lifted.get() {
            crate::text_input::sync(self);
        }
        self.ensure_ticking();
    }

    /// Handles one message from the engine; returns whether it was a
    /// batch (applied).
    fn handle(self: &Rc<Self>, message: Message, monitor: Option<&PerfMonitor>) -> bool {
        match message {
            Message::Batch(batch, sent, rasters) => {
                if let (Some(monitor), Some(sent)) = (monitor, sent) {
                    monitor.record_latency(sent.elapsed());
                }
                self.mounter.borrow_mut().rasters = rasters;
                self.apply(&batch);
                return true;
            }
            Message::Handled(events) => {
                self.events_handled.set(events);
                crate::text_input::engine_caught_up(self);
            }
            Message::Error(message) => {
                log::error!("{message}");
                #[cfg(feature = "dev")]
                if let Some(model) = &*self.test_model.borrow() {
                    model.error(message.to_string());
                }
                if let Some(f) = &*self.on_error.borrow() {
                    f(&message);
                }
            }
            Message::Frame => self.js_frame.set(true),
            Message::HotUpdateFailed => {
                if let Some(f) = &*self.on_hot_update_failed.borrow() {
                    f();
                }
            }
            Message::Resized(id, size) => {
                self.resize_late.set(false);
                crate::window::laid_out(self, id, size);
            }
            // A module's main-thread function: this surface is current
            // while it runs (`crate::native_view`, `crate::presenting_view`).
            Message::Run(task) => crate::presenting::run_for(Rc::downgrade(self), || task.run()),
            Message::RevealCaret(id, count) => {
                let view = self.mounter.borrow().views.get(&id).cloned();
                if let Some(view) = view {
                    crate::text_input::reveal_after_edit(&view, count);
                }
            }
            Message::Moved(rasters) => self.mounter.borrow().show_moved(rasters),
            Message::LoadChunk(id) => {
                // The chunk's file name is its id: `is_chunk_name`
                // (nsh-js) restricted it to a plain `<stem>.js`, so this
                // join cannot leave the directory. Chunks load as source:
                // they are files, and files can be replaced — bytecode
                // only comes from trusted resources (`Bundle::read`).
                let dir = self.chunks.borrow().clone();
                // Keep the reply tied to this engine if the app is replaced
                // while the file is being read. File I/O stays off AppKit's
                // main thread, as it does for images.
                let Some(control) = self.control.borrow().clone() else {
                    return false;
                };
                DispatchQueue::global_queue(GlobalQueueIdentifier::Priority(
                    DispatchQueueGlobalPriority::Default,
                ))
                .exec_async(move || {
                    match dir
                        .map(|dir| std::fs::read_to_string(dir.join(&id)))
                        .transpose()
                    {
                        Ok(Some(code)) => control.chunk_loaded(Chunk::source(id, code)),
                        Ok(None) => {
                            log::error!("chunk {id}: no chunk directory");
                            control.chunk_failed(id, "no chunk directory".to_owned());
                        }
                        Err(err) => {
                            log::error!("chunk {id}: {err}");
                            control.chunk_failed(id, err.to_string());
                        }
                    }
                });
            }
        }
        false
    }

    fn apply(self: &Rc<Self>, batch: &MountBatch) {
        self.capture_revision
            .set(self.capture_revision.get().wrapping_add(1));
        self.applying.set(true);
        self.apply_batch(batch);
        self.applying.set(false);
        // Messages that arrived during a nested run loop: on the main
        // queue's next turn, after the rest of what applied this batch.
        if self.drain_after_apply.take() {
            let key = self.key;
            DispatchQueue::main().exec_async(move || {
                if let Some(surface) = find(key) {
                    surface.drain();
                }
            });
        }
    }

    fn apply_batch(self: &Rc<Self>, batch: &MountBatch) {
        // A batch may change what a running frame callback has left (a
        // transition retargeted, a scroll view told to scroll) without
        // adding one: their deadlines are of before it, so each runs again
        // by now, without frames too, and tells its new one.
        let now = self.now();
        let was_suppressed = self.anim.borrow().animating() && !self.anim_wants_frames();
        let has_anim_ops = batch
            .items
            .iter()
            .any(|item| matches!(item, MountItem::Animation(_)));
        if was_suppressed && has_anim_ops {
            self.anim.borrow_mut().tick(now);
        }
        for (_, at) in self.frame_callbacks.borrow_mut().iter_mut() {
            *at = Some(now);
        }
        crate::access::prepare(batch);
        self.mounter.borrow_mut().begin_batch(&batch.items);
        for item in &batch.items {
            self.anim.borrow_mut().apply(item);
            if !matches!(
                item,
                MountItem::Animation(_) | MountItem::AnimationBindings { .. }
            ) {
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
        if let Some(window) = self.root.ns().window() {
            self.set_raster_scale(window.backingScaleFactor());
        }
        // Before a window shows: AppKit may resize it as it does, and the
        // batches of its new layout apply then ([`Surface::await_layout`]).
        #[cfg(feature = "dev")]
        if let Some(model) = &*self.test_model.borrow() {
            model.apply(batch);
        }
        crate::access::batch_applied();
        crate::window::batch_applied(self);
        crate::popup::sync(self);
    }

    /// Writes the animated values to the views and reports finished
    /// animations.
    pub(crate) fn write_animations(&self) {
        #[cfg(test)]
        self.animation_writes.set(self.animation_writes.get() + 1);
        self.values_written.set(true);
        let (finished, mut moved, repick) = {
            let mut anim = self.anim.borrow_mut();
            anim.write(&self.mounter.borrow());
            let mut moved = Vec::new();
            anim.write_components(
                |id| crate::native::has_component(self, id) || crate::gpu_view::has(self, id),
                |id, name, value| moved.push((id, std::sync::Arc::<str>::from(name), value)),
            );
            let finished = std::mem::take(&mut anim.finished);
            let repick = !finished.is_empty() && anim.take_moved();
            (finished, moved, repick)
        };
        // Shaders whose animated uniforms moved render from the next frame.
        crate::shader::wake(self);
        // GPU views' renderers take theirs on the render thread.
        crate::gpu_view::animated(self, &mut moved);
        // No surface state borrowed while the app's components run.
        crate::native::component_animated(self, moved);
        crate::scroll::pin_animated_sticky(self);
        if repick {
            crate::input::content_moved(self, None);
        }
        if !finished.is_empty() {
            self.control(|c| c.animations_finished(finished));
        }
    }

    /// Calls `f` on every display frame until it is done ([`Next`]); the
    /// first time by now even while no frames are drawn.
    pub(crate) fn add_frame_callback(
        self: &Rc<Self>,
        f: impl FnMut(&Rc<Surface>, f64) -> Next + 'static,
    ) {
        let now = self.now();
        self.frame_callbacks
            .borrow_mut()
            .push((Box::new(f), Some(now)));
        self.ensure_ticking();
    }

    /// The frame callback running now moves no input's pad: a scroll step,
    /// whose views carry their inputs' pads with them (by the container
    /// layer's transform, or by live bounds around an edited input,
    /// `crate::scroll`), while a pad hosted above transforms is followed
    /// anyway ([`Self::inputs_lifted`]). Such a
    /// frame skips [`crate::text_input::sync`]'s walk of the tree, which
    /// would otherwise run on every frame of a scroll (T-H0195).
    pub(crate) fn leaves_inputs(&self) {
        self.calls_leaving_inputs
            .set(self.calls_leaving_inputs.get() + 1);
    }

    /// [`Self::add_frame_callback`] for work that moves nothing on screen
    /// (a native view made a step per frame), which [`Self::moving`] does
    /// not count.
    pub(crate) fn add_background_callback(
        self: &Rc<Self>,
        mut f: impl FnMut(&Rc<Surface>, f64) -> Next + 'static,
    ) {
        self.background_frames.set(self.background_frames.get() + 1);
        self.add_frame_callback(move |surface, now| {
            let next = f(surface, now);
            if next == Next::Done {
                let n = surface.background_frames.get();
                surface.background_frames.set(n.saturating_sub(1));
            }
            next
        });
    }

    /// [`Self::add_frame_callback`] for freeing the views a batch deleted
    /// over the frames after it (`crate::mount::release_later`). Nothing
    /// reads those views any longer and freeing them shows nothing, so
    /// later batches do not wait for it ([`Self::defers_batches`]): else
    /// every batch after one that deleted a view waited for a display
    /// frame, and while none of the surface's windows shows (a panel
    /// replacing its content before it shows) for [`LATE`] past its
    /// deadline, batch after batch.
    pub(crate) fn add_release_callback(
        self: &Rc<Self>,
        mut f: impl FnMut(&Rc<Surface>, f64) -> Next + 'static,
    ) {
        self.release_frames.set(self.release_frames.get() + 1);
        self.add_frame_callback(move |surface, now| {
            let next = f(surface, now);
            if next == Next::Done {
                let n = surface.release_frames.get();
                surface.release_frames.set(n.saturating_sub(1));
            }
            next
        });
    }

    /// An image view waits for the next frame to load at its natural size
    /// ([`crate::image::SizeWait`]).
    pub(crate) fn add_size_wait(self: &Rc<Self>, wait: crate::image::SizeWait) {
        self.size_waits.borrow_mut().push(wait);
        self.ensure_ticking();
    }

    /// Whether an image view still waits for the next frame. The waits
    /// that ended without one (the load started when the view got its
    /// size, the view was deleted) are dropped from the end, up to the
    /// last one that still waits: asking costs no walk of the ones before
    /// it, which the frame checks one by one ([`Surface::tick`]).
    fn size_waiting(&self) -> bool {
        let mut waits = self.size_waits.borrow_mut();
        while let Some(wait) = waits.last() {
            if wait.waiting() {
                return true;
            }
            waits.pop();
        }
        false
    }

    /// Whether something on the surface moves and will stop, or is about
    /// to: batches waiting, a frame JS asked for, the animation graph's
    /// animations that end, the platform's own animations (transitions,
    /// navigation, scroll glides, keyframes that end), or a mouse button
    /// held (a drag, a gesture). Costly one-time work waits for it
    /// ([`when_idle`]). What repeats forever (a spinner's keyframes, a
    /// looping animated value) or only fades (a scroll indicator) is not
    /// counted: it never stops, so waiting for it would only delay the
    /// work (a web view's first load by [`crate::native`]'s `LOAD_WAIT`
    /// each time, a warm-up for good).
    pub(crate) fn moving(&self) -> bool {
        !self.queued.borrow().is_empty()
            || self.js_frame.get()
            || self.anim.borrow().finishing()
            || self.frame_callbacks.borrow().len() + self.ticking.get()
                > self.background_frames.get() + self.cosmetic_frames.get()
            || self.size_waiting()
            || objc2_app_kit::NSEvent::pressedMouseButtons() != 0
    }

    /// Calls `f` on every display frame while it returns true, for what
    /// only draws (a shader, a selection's autoscroll): nothing it does
    /// comes due without frames ([`Next::Frame`]).
    pub(crate) fn add_draw_callback(
        self: &Rc<Self>,
        mut f: impl FnMut(&Rc<Surface>, f64) -> bool + 'static,
    ) {
        self.add_frame_callback(move |surface, now| f(surface, now).into());
    }

    /// A frame callback's work left became cosmetic (`on`: a scroll
    /// indicator fading out, which shows nothing the app did; keyframes
    /// repeating forever, a spinner, which never end) or no longer is; it
    /// ends with `on` false.
    pub(crate) fn cosmetic_frame(&self, on: bool) {
        let n = self.cosmetic_frames.get();
        self.cosmetic_frames
            .set(if on { n + 1 } else { n.saturating_sub(1) });
    }

    /// Whether a native animation runs: the graph's (not one looping
    /// forever, which no test step waits for), the platform's own (scroll
    /// glides, zooms; not a scroll indicator's fade, after which nothing
    /// changes) or a view's transitions (not its keyframes repeating
    /// forever); or batches wait for the next frame.
    #[cfg(feature = "dev")]
    pub(crate) fn animating(&self) -> bool {
        self.anim.borrow().finishing()
            || self.frame_callbacks.borrow().len() > self.cosmetic_frames.get()
            || self.size_waiting()
            || !self.queued.borrow().is_empty()
            || self.native.hosted_content_loading()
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
        let Some(mut cur) = mounter.views.get(&id).cloned() else {
            return false;
        };
        for _ in 0..256 {
            {
                let state = cur.state();
                if state.style().hidden || state.nav_hidden {
                    return false;
                }
            }
            if cur.id() == ROOT_ID || cur.ivars().has_window() {
                return true;
            }
            if crate::popup::any_open() && crate::popup::adopted(&cur) {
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

    /// Whether batches wait for the start of the next frame: while native
    /// animations or the platform's own (scroll glides, zooms) run, so
    /// their frames are not delayed by batches landing between them, and
    /// behind batches already waiting. A frame JS asked for alone does not
    /// make them wait: what it draws shows in the frame it was asked for.
    /// Neither does freeing deleted views ([`Self::add_release_callback`]),
    /// nor an image's wait for a size that ended ([`Self::size_waiting`]).
    fn defers_batches(&self) -> bool {
        !self.queued.borrow().is_empty()
            || self.anim_wants_frames()
            || self.frame_callbacks.borrow().len() > self.release_frames.get()
            || self.size_waiting()
    }

    /// Whether the display link should run (animations, frame callbacks,
    /// a JS frame request): while it does, a bounds commit mid-scroll
    /// lands on a live frame.
    pub(crate) fn wants_frames(&self) -> bool {
        self.js_frame.get()
            || !self.queued.borrow().is_empty()
            || self.anim_wants_frames()
            || !self.frame_callbacks.borrow().is_empty()
            || self.size_waiting()
    }

    /// Runs the display link while animations run or JS wants a frame (or
    /// a performance monitor measures), made from the root of a window
    /// that shows ([`crate::window::link_root`]): the window it followed
    /// may have hidden, closed or been covered since it last ran, and its
    /// link would not fire.
    /// Whether the surface's display link is currently unpaused and ticking.
    #[cfg(feature = "dev")]
    pub(crate) fn display_link_running(&self) -> bool {
        self.link
            .borrow()
            .as_ref()
            .is_some_and(|l| !l.link.isPaused())
    }

    pub(crate) fn ensure_ticking(self: &Rc<Self>) {
        if !self.wants_frames() {
            if self.anim.borrow().animating() {
                self.keep_deadline();
            }
            if self.perf.borrow().is_none() {
                if let Some(link) = self.link.borrow().as_ref() {
                    link.link.setPaused(true);
                }
                return;
            }
        } else {
            self.keep_deadline();
        }
        let root = {
            let link = self.link.borrow();
            crate::window::link_root(self, link.as_ref().map(|l| &l.root))
        };
        if let Some(link) = &*self.link.borrow()
            && link.root == root
        {
            if link.link.isPaused() {
                // The window may have moved to another screen meanwhile.
                self.capped_frames.set((0, 0.0));
                self.link_rate.set(self.frame_rate());
                link.link
                    .setPreferredFrameRateRange(self.frame_rate_range(&link.root));
                link.link.setPaused(false);
            } else {
                // What starts now may want more frames than what runs;
                // only a full frame lowers the rate (`ticked`).
                self.update_frame_rate(link, true);
            }
            return;
        }
        self.make_link(root);
    }

    /// Makes the display link from `root`, the root view of the window it
    /// follows ([`crate::window::link_root`]), in place of the one there
    /// was: it runs, at the rate what wants frames needs on that window's
    /// screen.
    fn make_link(&self, root: NshView) {
        if let Some(old) = self.link.borrow_mut().take() {
            old.link.invalidate();
        }
        let ticker = Ticker::alloc(self.mtm).set_ivars(self.key);
        // SAFETY: NSObject's initializer.
        let ticker: Retained<Ticker> = unsafe { msg_send![super(ticker), init] };
        // SAFETY: `tick:` takes the display link, as the selector requires;
        // the link retains its target.
        let link = unsafe {
            root.ns()
                .displayLinkWithTarget_selector(&ticker, sel!(tick:))
        };
        self.capped_frames.set((0, 0.0));
        self.link_rate.set(self.frame_rate());
        link.setPreferredFrameRateRange(self.frame_rate_range(&root));
        // SAFETY: the main run loop exists while the app runs.
        unsafe {
            link.addToRunLoop_forMode(
                &objc2_foundation::NSRunLoop::mainRunLoop(),
                objc2_foundation::NSRunLoopCommonModes,
            )
        };
        *self.link.borrow_mut() = Some(DisplayLink { link, root });
    }

    /// A window of the surface showed, hid, closed, was minimized, covered
    /// or uncovered, or moved to another screen: the display link moves to
    /// the window it should follow ([`crate::window::link_root`]), as the
    /// one it followed may give no frames now (the app's own window the
    /// user scrolls, while the main window hides). A running link is made
    /// again from that window's root; a paused one goes, and
    /// [`Surface::ensure_ticking`] makes the next there.
    pub(crate) fn follow_windows(&self) {
        let (root, running) = {
            let Ok(link) = self.link.try_borrow() else {
                return;
            };
            let Some(link) = link.as_ref() else {
                return;
            };
            let root = crate::window::link_root(self, Some(&link.root));
            if root == link.root {
                return;
            }
            (root, !link.link.isPaused())
        };
        if running {
            self.make_link(root);
        } else if let Some(old) = self.link.borrow_mut().take() {
            old.link.invalidate();
        }
    }

    /// True while a display frame runs, false while a deadline steps
    /// without one: what a frame callback starting an animation's clock
    /// counts as its first frame (`transition::Live::step_frame`).
    pub(crate) fn display_frame(&self) -> bool {
        self.drawn.get()
    }

    /// A frame callback that keeps running needs at most `hz` frames per
    /// second (a keyframe animation alone on its view): it says so on each
    /// of its frames.
    pub(crate) fn cap_frame(&self, hz: f32) {
        let (count, highest) = self.capped_frames.get();
        self.capped_frames.set((count + 1, highest.max(hz)));
    }

    /// The highest frame rate what wants frames needs, in Hz: the graph's
    /// animations ([`nsh_core::animation::Graph::frame_rate`]) and the
    /// frame callbacks that asked for a rate. `None`, the screen's
    /// highest, as soon as one runs uncapped or anything else wants frames:
    /// a JS frame request, batches waiting, a frame callback without a rate
    /// (transitions, scroll glides, gestures), an image waiting for its size.
    fn frame_rate(&self) -> Option<f32> {
        if self.js_frame.get() || !self.queued.borrow().is_empty() || self.size_waiting() {
            return None;
        }
        let (capped, highest) = self.capped_frames.get();
        if self.frame_callbacks.borrow().len() > capped {
            return None;
        }
        let callbacks = (capped > 0).then_some(highest);
        if !self.anim_wants_frames() {
            return callbacks;
        }
        let graph = self.anim.borrow().frame_rate();
        match callbacks {
            Some(_) => nsh_core::animation::highest_frame_rate(graph, callbacks),
            None => graph,
        }
    }

    /// Asks the display link for the rate what runs needs, when it changed
    /// (`raise_only`: when it is higher).
    fn update_frame_rate(&self, link: &DisplayLink, raise_only: bool) {
        let rate = self.frame_rate();
        let old = self.link_rate.get();
        let changed = match (old, rate) {
            (Some(old), Some(new)) => new > old || (!raise_only && new < old),
            (Some(_), None) => true,
            (None, Some(_)) => !raise_only,
            (None, None) => false,
        };
        if changed {
            self.link_rate.set(rate);
            link.link
                .setPreferredFrameRateRange(self.frame_rate_range(&link.root));
        }
    }

    /// The frame rates the display link asks for ([`frame_rate_range`]) at
    /// the rate it was last asked for, on the screen of `root`'s window
    /// (the window the link follows).
    fn frame_rate_range(&self, root: &NshView) -> objc2_quartz_core::CAFrameRateRange {
        let max = self.screen_max(root);
        self.link_screen_max.set(max);
        frame_rate_range(self.link_rate.get(), max)
    }

    /// The highest refresh rate of the screen `root`'s window is on (the
    /// main screen while it is in no window), in Hz.
    fn screen_max(&self, root: &NshView) -> f32 {
        root.ns()
            .window()
            .and_then(|w| w.screen())
            .or_else(|| objc2_app_kit::NSScreen::mainScreen(self.mtm))
            .map_or(60, |s| s.maximumFramesPerSecond())
            .max(1) as f32
    }

    /// Asks the display link for its rates again when the screen of the
    /// window it follows refreshes at another rate than the one they were
    /// made for: the window moved to another screen, or the screen's mode
    /// changed. The link follows the window's screen, but its rates stay
    /// what they were asked for: one resumed on a 60 Hz screen and kept
    /// running (a looping animation, the performance monitor) stays at
    /// 60 Hz on a 120 Hz one.
    fn follow_screen(&self, link: &DisplayLink) {
        if self.screen_max(&link.root) != self.link_screen_max.get() {
            link.link
                .setPreferredFrameRateRange(self.frame_rate_range(&link.root));
        }
    }

    /// When the next thing that changes the app's state comes due without
    /// a frame: an animation of the graph or a frame callback ending, a
    /// batch waiting for a frame (`now`). `None` when only drawing is
    /// left: an animation looping forever, a JS frame request.
    fn deadline(&self, now: f64) -> Option<f64> {
        let queued = (!self.queued.borrow().is_empty()).then_some(now);
        let callbacks = self
            .frame_callbacks
            .borrow()
            .iter()
            .filter_map(|(_, at)| *at)
            .reduce(f64::min);
        // An image view still waiting for a size is due now, as the frame
        // callback it was.
        let waits = self.size_waiting().then_some(now);
        [self.anim.borrow().deadline(now), callbacks, queued, waits]
            .into_iter()
            .flatten()
            .reduce(f64::min)
    }

    /// Makes what comes due happen on time while no frames are drawn: the
    /// display link does not fire while none of the surface's windows
    /// shows (hidden, minimized or covered) or the screen is locked, and
    /// animations must still end (a transition detaches its views when it
    /// does, a modal reports its dismissal, an animation its end to JS). A
    /// timer waits for the next deadline ([`Surface::deadline`]) and a
    /// little more ([`LATE`]); if no frame ran since it came due, it runs
    /// one, which steps everything to its time, ends what ended and gives
    /// the next deadline. While a window shows, frames always come first
    /// and the timer does nothing: frames are the display link's only.
    /// Nothing is scheduled for what only draws (a spinner, a JS frame
    /// request), so a hidden window with an endless animation does no
    /// work.
    fn keep_deadline(self: &Rc<Self>) {
        let now = self.now();
        // A test's app runs as on screen whatever covers its window (the
        // test windows do not come to the front): what wants a frame gets
        // one a frame later when the link gives none, drawing too (a JS
        // frame request, a list binding its rows over frames).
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
        let scheduled = self.last_tick.get();
        let ms = keeper_wait(at, scheduled, now, late);
        after(ms, move || {
            let Some(surface) = find(key) else { return };
            // An earlier deadline took its place and schedules on.
            if surface.keeper.get() != Some(at) {
                return;
            }
            surface.keeper.set(None);
            if keeper_runs_frame(at, scheduled, surface.last_tick.get()) {
                let real = objc2_quartz_core::CACurrentMediaTime();
                let period = surface.clock(real) - surface.last_tick.get();
                surface.frame(real, period, false);
            }
            surface.keep_deadline();
        });
    }

    /// The animation clock now, in seconds: `CACurrentMediaTime` unless a
    /// test held the app's clock ([`Surface::clock`]).
    pub(crate) fn now(&self) -> f64 {
        self.clock(objc2_quartz_core::CACurrentMediaTime())
    }

    /// The animation clock at `real` on `CACurrentMediaTime`'s clock
    /// (seconds): what the animations the surface steps itself go by (the
    /// animation graph, transitions, navigation, scroll glides, frame
    /// callbacks), and the input times they compare with. While a test
    /// holds the app's clock (`nsh test`'s `clock.pause()`,
    /// [`Surface::held_clock`]), it is the engine's clock from where it was
    /// held: the animations stand still until the test moves the clock, and
    /// go on from where they stood once it lets go, the real time that
    /// passed meanwhile not counting ([`Surface::held_by`]). What Core
    /// Animation times itself (image fades, animated images) keeps real
    /// time.
    pub(crate) fn clock(&self, real: f64) -> f64 {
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
                    self.held_by.set(self.held_by.get() + released.by());
                }
            }
            real + self.held_by.get()
        }
    }

    /// The animation clock while a test holds the app's manual clock
    /// (`model`): where this one stood when the hold began, plus what the
    /// engine's clock did since, which is only what the test moved it
    /// (`clock.runFor`). Where this one stood includes what the holds before
    /// it left, which no frame has taken yet. `None` when no test holds it.
    /// When the hold began is read on `CACurrentMediaTime`, not on a
    /// display link's timestamps, which lie a frame before or after it: the
    /// held time would differ from one caller to the next.
    #[cfg(feature = "dev")]
    fn held_clock(&self, model: &nsh_testing::agent::Model) -> Option<f64> {
        let held = model.hold()?;
        let began = objc2_quartz_core::CACurrentMediaTime() - held.at.elapsed().as_secs_f64();
        let then = began + self.held_by.get() + model.release_by();
        let now = model.clock()?.now();
        Some(then + now.saturating_duration_since(held.clock).as_secs_f64())
    }

    /// Whether `nsh test --target` drives the app ([`Surface::set_test_model`]).
    pub(crate) fn testing(&self) -> bool {
        #[cfg(feature = "dev")]
        return self.testing.get();
        #[cfg(not(feature = "dev"))]
        false
    }

    fn ticked(self: &Rc<Self>, link: &CADisplayLink) {
        // A link another took the place of (made from another window's
        // root) gives no more frames: one clock at a time.
        let ours = self
            .link
            .borrow()
            .as_ref()
            .is_some_and(|l| std::ptr::eq(&*l.link, link));
        if !ours {
            link.invalidate();
            return;
        }
        let now = link.timestamp();
        self.frame(now, link.targetTimestamp() - link.timestamp(), true);
        // The frame may have made the link again, from another window.
        let current = self.link.borrow();
        let Some(current) = current.as_ref() else {
            return;
        };
        if !self.wants_frames() && self.perf.borrow().is_none() {
            current.link.setPaused(true);
        } else {
            self.follow_screen(current);
            self.update_frame_rate(current, false);
        }
    }

    /// One display frame at `real` (`CACurrentMediaTime`'s clock), `period`
    /// seconds after the previous one (the display link's, `drawn`, or one
    /// a deadline ran without a frame). It runs at that time on the
    /// animation clock ([`Surface::clock`]).
    pub(crate) fn frame(self: &Rc<Self>, real: f64, period: f64, drawn: bool) {
        // A frame in a nested run loop while a batch is applied (#3175):
        // skipped, the batch is not whole yet. The next one runs after it
        // (the display link fires again; `last_tick` is left as it was, so
        // a deadline still runs one).
        if self.applying.get() {
            return;
        }
        self.capture_revision
            .set(self.capture_revision.get().wrapping_add(1));
        let clock = objc2_quartz_core::CACurrentMediaTime();
        self.last_tick.set(self.clock(clock));
        let now = self.clock(real);
        let Some(monitor) = self.perf.borrow().clone() else {
            return quiet(|| self.tick(now, drawn));
        };
        let start = Instant::now();
        let dirty = self.wants_frames();
        quiet(|| self.tick(now, drawn));
        let ticked = Instant::now();
        let cost = ticked.duration_since(start);
        monitor.record_work(cost, dirty);
        crate::fps::ticked(cost);
        monitor.vsync(
            vsync_at(start, clock, real, drawn, ticked),
            Duration::from_secs_f64(period.max(0.0)),
        );
    }

    /// `drawn`: a display link frame; a deadline's keeps the real time
    /// ([`nsh_core::animation::Animator::tick_frame`]).
    fn tick(self: &Rc<Self>, now: f64, drawn: bool) {
        self.drawn.set(drawn);
        let applied = self.apply_queued(FRAME_BATCHES);
        let changed = if self.anim.borrow().animating() {
            let mut anim = self.anim.borrow_mut();
            if drawn {
                anim.tick_frame(now)
            } else {
                anim.tick(now)
            }
        } else {
            false
        };
        let finished = !self.anim.borrow().finished.is_empty();
        // An animating graph can hold every value on a frame (a delay, a
        // stepped easing, a sequence between steps): only a changed value
        // needs writing, while a finished animation still reports its end.
        if applied || changed || finished {
            self.write_animations();
        }
        let callbacks = std::mem::take(&mut *self.frame_callbacks.borrow_mut());
        // Taken with them: an image a callback of this frame makes wait
        // loads on the next one, as its own callback did.
        let mut waits = std::mem::take(&mut *self.size_waits.borrow_mut());
        let calls = callbacks.len();
        self.calls_leaving_inputs.set(0);
        self.ticking.set(callbacks.len());
        // The callbacks kept say again which rate they need.
        self.capped_frames.set((0, 0.0));
        let mut kept: Vec<(FrameCallback, Option<f64>)> = callbacks
            .into_iter()
            .filter_map(|(mut f, _)| match f(self, now) {
                Next::Done => None,
                Next::Frame => Some((f, None)),
                Next::At(at) => Some((f, Some(at))),
            })
            .collect();
        self.ticking.set(0);
        let called = calls > self.calls_leaving_inputs.get();
        {
            let mut added = self.frame_callbacks.borrow_mut();
            kept.append(&mut added);
            *added = kept;
        }
        for wait in waits.drain(..) {
            wait.due(self);
        }
        // The emptied list goes back unless a view waits again, so a frame
        // with waits allocates none.
        {
            let mut waiting = self.size_waits.borrow_mut();
            if waiting.is_empty() {
                *waiting = waits;
            }
        }
        if self.js_frame.replace(false) {
            self.control(|c| c.frame());
        }
        // A batch changes more than moves count (clips, deletions); else
        // only a move can show a view put off. A transform counts only
        // when its subtree has deferred drawing or placement, so an
        // endless animation elsewhere does not force a pass every frame.
        let moved = self.needs_revisit();
        if applied || moved {
            self.revisit();
        }
        // A pad hosted above its input's transforms takes the place those
        // transforms show, so it follows them this frame. Only what can
        // move, show or hide an input, or put a transform above it, asks
        // for a walk: a batch, an animation whose values changed, a frame
        // callback (transitions, navigation), values a gesture wrote, a
        // move, or a pad lifted already. A still frame skips it, and so
        // does an animating frame whose values held, as does a frame that
        // only scrolled ([`Self::leaves_inputs`]) (T-H0195).
        let written = self.values_written.replace(false);
        if applied || changed || called || moved || written || self.inputs_lifted.get() {
            crate::text_input::sync(self);
        }
    }

    /// Applies the batches that waited for this frame, in order, until
    /// `budget` is spent (at least one): the rest wait for the next frame,
    /// so one frame's main-thread work stays bounded when the engine sent
    /// several. A batch is the state of one commit and is applied whole.
    /// Whether any was.
    fn apply_queued(self: &Rc<Self>, budget: std::time::Duration) -> bool {
        if self.queued.borrow().is_empty() {
            return false;
        }
        let monitor = self.perf.borrow().clone();
        let start = Instant::now();
        let mut applied = false;
        while !applied
            || start.elapsed() < budget
            || matches!(self.queued.borrow().front(), Some(Message::Handled(_)))
        {
            let Some(message) = self.queued.borrow_mut().pop_front() else {
                break;
            };
            applied |= self.handle(message, monitor.as_deref());
        }
        applied
    }

    /// `view`, already marked stale, is drawn at the next pass if it can be
    /// seen. It may be placed while a batch holds the mounter, which is why
    /// it waits here.
    pub(crate) fn draw_when_shown(&self, view: NshView) {
        self.resized.borrow_mut().push(view);
    }

    /// The window's live resize starts or ends.
    pub(crate) fn live_resize(&self, on: bool) {
        if let Ok(mut mounter) = self.mounter.try_borrow_mut() {
            mounter.set_live_resize(on);
        }
        if !on {
            self.revisit();
        }
    }

    /// Whether something that can show a deferred view moved since the last
    /// revisit pass, or a view was queued while a batch held the mounter.
    pub(crate) fn needs_revisit(&self) -> bool {
        crate::sight::moves() != self.revisited.get() || !self.resized.borrow().is_empty()
    }

    /// Runs [`Self::revisit`] inside [`quiet`] only when
    /// [`Self::needs_revisit`] holds, so input events that queue work for the
    /// next display-link tick (such as resampled trackpad scrolls) do not force
    /// a redundant pass.
    pub(crate) fn revisit_if_moved(&self) {
        if self.needs_revisit() {
            quiet(|| self.revisit());
        }
    }

    /// Draws views whose drawing changed out of sight and that show now
    /// ([`Mounter::draw_when_shown`]); after anything that moves views.
    pub(crate) fn revisit(&self) {
        // Taken before the pass: a move during it is revisited next frame.
        let moves = crate::sight::moves();
        if let Ok(mounter) = self.mounter.try_borrow() {
            mounter.place_shown();
        }
        if let Ok(mounter) = self.mounter.try_borrow()
            && mounter.adopt_stale(&mut self.resized.borrow_mut())
            && mounter.revisit()
        {
            self.revisited.set(moves);
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        let key = self.key;
        crate::pointer_lock::unlock_surface_key(key);
        if let Some(link) = self.link.borrow_mut().take() {
            link.link.invalidate();
        }
        crate::text_input::disposed(key);
        crate::tray::release(key);
        crate::dock::release(key);
        crate::global_shortcut::release(key);
        // A surface dropped without stopping takes its alerts and panels
        // with it: a sheet left on an embedding app's window, or an alert
        // shown on its own (an app-modal loop), would wait for an answer no
        // one hears.
        crate::system::clear(self);
        self.media_session.clear();
        crate::panels::close(self);
        let _ = SURFACES.try_with(|s| s.borrow_mut().remove(&key));
    }
}

/// The frame rates a display link asks for to run at `rate` Hz (`None`:
/// the screen's highest) on a screen of `max` Hz: `rate` within the
/// screen's as the preferred and the highest, and at least 80 Hz below
/// it on a faster screen (else the link may settle on 60) or the rate
/// itself on a slower one, so a request of 30 Hz is honored.
fn frame_rate_range(rate: Option<f32>, max: f32) -> objc2_quartz_core::CAFrameRateRange {
    let max = max.max(1.0);
    let preferred = rate.map_or(max, |rate| rate.clamp(1.0, max));
    objc2_quartz_core::CAFrameRateRange {
        minimum: preferred.min(80.0),
        maximum: preferred,
        preferred,
    }
}

/// How long after it is asked a warm-up waits for the surface to be idle
/// ([`when_idle`]), and again while something on it moves.
const IDLE_DELAY_MS: u64 = 400;

/// Runs `f` on the main queue once `surface` is idle: in
/// [`IDLE_DELAY_MS`], and again later for as long as something on it moves
/// ([`Surface::moving`]), so a costly step never holds an animation's
/// frame; never once the surface is gone. For one-time warm-ups of system
/// state a later frame would otherwise pay for.
pub(crate) fn when_idle(surface: &Surface, f: fn()) {
    when_idle_key(surface.key, f);
}

/// [`when_idle`] for the surface of `key` ([`Surface::key`]), which a
/// warm-up of several steps keeps between them.
pub(crate) fn when_idle_key(key: u64, f: fn()) {
    fn wait(key: u64, f: fn()) {
        after(IDLE_DELAY_MS, move || match find(key) {
            None => {}
            Some(surface) if surface.moving() => wait(key, f),
            Some(_) => f(),
        });
    }
    wait(key, f);
}

/// Runs `f` on the main queue after `ms` milliseconds.
pub(crate) fn after(ms: u64, f: impl FnOnce() + Send + 'static) {
    let when = dispatch2::DispatchTime::NOW.time((ms * 1_000_000) as i64);
    if let Err(err) = DispatchQueue::main().after(when, f) {
        log::error!("cannot schedule a frame: {err:?}");
    }
}

/// Runs `f` with Core Animation's implicit animations off: layers change
/// at once, as the core said (animations are explicit).
pub(crate) fn quiet<R>(f: impl FnOnce() -> R) -> R {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    let r = f();
    CATransaction::commit();
    r
}

/// How many milliseconds the timer that keeps deadline `at` waits
/// ([`Surface::keep_deadline`]): until `late` after it. A deadline the last
/// frame (at `last_tick`) did not move past is due already, and the frame
/// that ran then did not end it: the timer waits `late` after that frame,
/// not 0 ms, so a deadline left in the past (its window closed, nothing
/// steps it) cannot reschedule itself in a busy loop (#3392).
fn keeper_wait(at: f64, last_tick: f64, now: f64, late: f64) -> u64 {
    let due = at.max(last_tick);
    ((due + late - now).max(0.0) * 1000.0).ceil() as u64
}

/// Whether the timer that kept deadline `at`, scheduled when the last frame
/// had run at `scheduled`, runs a frame when it fires and the last frame ran
/// at `last_tick`: when no frame ran since the deadline came due, or none
/// ran since it was scheduled. A deadline already past when it was
/// scheduled still gets a frame, which steps what set it, instead of the
/// timer skipping and rescheduling it forever while no window draws
/// (#3392).
fn keeper_runs_frame(at: f64, scheduled: f64, last_tick: f64) -> bool {
    last_tick < at || last_tick <= scheduled
}

/// When the performance monitor counts a frame's refresh
/// ([`nsh_engine::perf::PerfMonitor::vsync`]): a display link frame at the
/// link's timestamp `now` (`CACurrentMediaTime`'s clock), as an `Instant`
/// from `entry` and `clock`, read together when the frame began; so the
/// gaps between frames are whole refreshes, a skipped one a gap of two,
/// however long each frame's tick took. A frame a deadline ran without
/// the link keeps the time its tick ended (`ticked`).
fn vsync_at(entry: Instant, clock: f64, now: f64, drawn: bool, ticked: Instant) -> Instant {
    if !drawn {
        return ticked;
    }
    let since = clock - now;
    let at = if since >= 0.0 {
        entry.checked_sub(Duration::from_secs_f64(since))
    } else {
        entry.checked_add(Duration::from_secs_f64(-since))
    };
    at.unwrap_or(entry)
}

#[cfg(test)]
mod tests {
    use std::{
        rc::Rc,
        sync::{Mutex, MutexGuard},
        time::{Duration, Instant},
    };

    use nsh_core::{
        Bounds, LayoutAnimation, LayoutCurve, LayoutTransition, MountBatch, MountItem, Point,
        ViewKind, ViewStyle,
        animation::{AnimationOp, AnimationProp, Composite, Driver, Easing, StepPosition},
        geometry::Points,
    };
    use nsh_engine::{Environment, perf::PerfMonitor};
    use objc2::MainThreadMarker;

    use super::{Surface, frame_rate_range, keeper_runs_frame, keeper_wait, vsync_at};

    /// Detached AppKit views share class/object state across unit tests.
    fn detached_views_lock() -> MutexGuard<'static, ()> {
        static DETACHED_VIEWS: Mutex<()> = Mutex::new(());
        DETACHED_VIEWS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn detached_surface() -> Rc<Surface> {
        // SAFETY: the marker is used only for a detached hierarchy: the test
        // opens no window, starts no application or event monitor, and keeps
        // every view on this thread.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        Surface::detached_for_tests(mtm, Environment::default())
    }

    fn hide_bound_view(surface: &Rc<Surface>) {
        surface.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 10,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child: 10,
                    before: None,
                },
                MountItem::ViewStyle {
                    id: 10,
                    style: Box::new(ViewStyle {
                        hidden: true,
                        ..ViewStyle::default()
                    }),
                },
                MountItem::Animation(AnimationOp::CreateValue {
                    node: 1,
                    value: 0.0,
                }),
                MountItem::AnimationBindings {
                    id: 10,
                    bindings: vec![(AnimationProp::Opacity, 1)],
                },
            ],
        });
    }

    fn timing(ms: f32) -> Driver {
        Driver::Timing {
            to: 1.0,
            duration_ms: ms,
            easing: Easing::Linear,
            delay_ms: 0.0,
            frame_rate: None,
        }
    }

    fn mount_animation(
        surface: &Rc<Surface>,
        prop: AnimationProp,
        value: f32,
        driver: Driver,
        animation: u32,
    ) {
        surface.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 10,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child: 10,
                    before: None,
                },
                MountItem::Animation(AnimationOp::CreateValue { node: 1, value }),
                MountItem::AnimationBindings {
                    id: 10,
                    bindings: vec![(prop, 1)],
                },
                MountItem::Animation(AnimationOp::Start {
                    node: 1,
                    animation,
                    driver,
                }),
            ],
        });
    }

    fn mounted_view(surface: &Rc<Surface>) -> crate::view::NshView {
        surface
            .mounter
            .borrow()
            .views
            .get(&10)
            .cloned()
            .expect("mounted view")
    }

    #[test]
    fn hidden_endless_animation_neither_defers_batches_nor_arms_a_deadline() {
        let _guard = detached_views_lock();
        let surface = detached_surface();
        hide_bound_view(&surface);
        surface
            .anim
            .borrow_mut()
            .apply(&MountItem::Animation(AnimationOp::StartComposite {
                animation: 1,
                key: 1,
                spec: Composite::Loop {
                    child: Box::new(Composite::Run {
                        node: 1,
                        driver: timing(1_000.0),
                    }),
                    iterations: None,
                    reset: true,
                },
            }));

        assert!(surface.anim.borrow().animating());
        assert!(!surface.anim_wants_frames());
        assert!(!surface.wants_frames());
        assert!(!surface.defers_batches());
        surface.ensure_ticking();
        assert!(surface.keeper.get().is_none());
    }

    #[test]
    fn hidden_finite_animation_needs_no_frames_but_keeps_its_deadline() {
        let _guard = detached_views_lock();
        let surface = detached_surface();
        hide_bound_view(&surface);
        surface
            .anim
            .borrow_mut()
            .apply(&MountItem::Animation(AnimationOp::Start {
                node: 1,
                animation: 2,
                driver: timing(100.0),
            }));

        assert!(surface.anim.borrow().animating());
        assert!(!surface.anim_wants_frames());
        assert!(!surface.wants_frames());
        surface.ensure_ticking();
        assert!(surface.keeper.get().is_some());
    }

    #[test]
    fn nav_hidden_and_presented_modal_drive_live_visibility() {
        let _guard = detached_views_lock();
        let surface = detached_surface();
        surface.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 9,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child: 9,
                    before: None,
                },
                MountItem::Create {
                    id: 10,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child: 10,
                    before: None,
                },
                MountItem::Animation(AnimationOp::CreateValue {
                    node: 1,
                    value: 0.0,
                }),
                MountItem::AnimationBindings {
                    id: 10,
                    bindings: vec![(AnimationProp::Opacity, 1)],
                },
                MountItem::Animation(AnimationOp::StartComposite {
                    animation: 1,
                    key: 1,
                    spec: Composite::Loop {
                        child: Box::new(Composite::Run {
                            node: 1,
                            driver: timing(1_000.0),
                        }),
                        iterations: None,
                        reset: true,
                    },
                }),
            ],
        });
        assert!(surface.anim_wants_frames());
        let view = surface.mounter.borrow().views.get(&10).cloned().unwrap();
        view.set_nav_hidden(true);
        assert!(!surface.anim_wants_frames());
        view.set_nav_hidden(false);
        assert!(surface.anim_wants_frames());

        // A modal is presented on the surface host rather than clipped by
        // its logical parent: hiding that parent does not suppress it.
        surface.apply(&MountBatch {
            items: vec![
                MountItem::ViewStyle {
                    id: 9,
                    style: Box::new(ViewStyle {
                        hidden: true,
                        ..ViewStyle::default()
                    }),
                },
                MountItem::Create {
                    id: 20,
                    kind: ViewKind::Modal,
                },
                MountItem::Insert {
                    parent: 9,
                    child: 20,
                    before: None,
                },
                MountItem::Animation(AnimationOp::CreateValue {
                    node: 2,
                    value: 0.0,
                }),
                MountItem::AnimationBindings {
                    id: 20,
                    bindings: vec![(AnimationProp::Opacity, 2)],
                },
                MountItem::Animation(AnimationOp::StartComposite {
                    animation: 2,
                    key: 2,
                    spec: Composite::Loop {
                        child: Box::new(Composite::Run {
                            node: 2,
                            driver: timing(1_000.0),
                        }),
                        iterations: None,
                        reset: true,
                    },
                }),
            ],
        });
        view.set_nav_hidden(true);
        assert!(surface.anim_wants_frames());
    }

    #[test]
    fn deleted_view_with_disappear_animation_unparents_when_done() {
        let _guard = detached_views_lock();
        let surface = detached_surface();
        surface.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 10,
                    kind: ViewKind::View,
                },
                MountItem::Frame {
                    id: 10,
                    frame: Bounds::new(
                        Point::new(Points(0.0), Points(0.0)),
                        nsh_core::Size::new(Points(20.0), Points(20.0)),
                    ),
                },
                MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child: 10,
                    before: None,
                },
            ],
        });
        let view = surface
            .root
            .child_views()
            .into_iter()
            .find(|view| view.id() == 10)
            .expect("mounted view");
        assert!(view.has_parent());

        surface.apply(&MountBatch {
            items: vec![
                MountItem::LayoutAnimation(LayoutAnimation {
                    delete: Some(LayoutTransition::new(LayoutCurve::Linear, 100.0)),
                    ..LayoutAnimation::default()
                }),
                MountItem::Delete { id: 10 },
            ],
        });
        assert!(view.has_parent(), "the disappear animation keeps the view");
        assert!(!surface.frame_callbacks.borrow().is_empty());

        // Display frames at 60 Hz: a first frame that comes late would
        // move the fade's start (`Live::step_frame`).
        let start = objc2_quartz_core::CACurrentMediaTime();
        for frame in 1..=3 {
            surface.frame(start + f64::from(frame) / 60.0, 1.0 / 60.0, true);
        }
        assert!(view.has_parent(), "the view leaves before its fade ends");
        for frame in 4..=12 {
            surface.frame(start + f64::from(frame) / 60.0, 1.0 / 60.0, true);
        }
        assert!(!view.has_parent(), "the finished delete did not unparent");
    }

    #[test]
    fn a_held_animation_frame_skips_writes_and_input_sync() {
        let _guard = detached_views_lock();
        let surface = detached_surface();
        let stepped = Driver::Timing {
            to: 1.0,
            duration_ms: 1_000.0,
            easing: Easing::Steps(2, StepPosition::JumpEnd),
            delay_ms: 0.0,
            frame_rate: None,
        };
        mount_animation(&surface, AnimationProp::Opacity, 0.0, stepped, 1);
        let view = mounted_view(&surface);
        let mut changed_at = None;
        for frame in 0..=60 {
            surface.frame(f64::from(frame) / 60.0, 1.0 / 60.0, true);
            if view.state().anim().opacity == Some(0.5) {
                changed_at = Some(frame);
                break;
            }
        }
        let changed_at = changed_at.expect("animation reached its second step");
        assert!(surface.anim.borrow().animating());
        let writes = surface.animation_writes.get();
        let syncs = surface.input_syncs.get();
        assert!(writes > 0, "changed frame did not write animations");
        assert!(syncs > 0, "changed frame did not sync inputs");

        // The next display frame stays in the same step: the graph still
        // animates, but no value changed.
        surface.frame(f64::from(changed_at + 1) / 60.0, 1.0 / 60.0, true);
        assert!(surface.anim.borrow().animating());
        assert_eq!(surface.animation_writes.get(), writes);
        assert_eq!(surface.input_syncs.get(), syncs);
        assert_eq!(view.state().anim().opacity, Some(0.5));
    }

    #[test]
    fn a_finished_animation_with_an_unchanged_value_still_reports_it() {
        let _guard = detached_views_lock();
        let surface = detached_surface();
        mount_animation(
            &surface,
            AnimationProp::Opacity,
            1.0,
            Driver::Timing {
                to: 1.0,
                duration_ms: 90.0,
                easing: Easing::Linear,
                delay_ms: 0.0,
                frame_rate: None,
            },
            1,
        );
        let view = mounted_view(&surface);
        for frame in 0..=5 {
            surface.frame(f64::from(frame) / 60.0, 1.0 / 60.0, true);
        }
        assert!(surface.anim.borrow().animating());
        assert!(surface.anim.borrow().finished.is_empty());
        let writes = surface.animation_writes.get();
        // The value was 1.0 from the start and stays 1.0: this frame only
        // ends the animation, whose end must still be written and reported.
        surface.frame(0.1, 1.0 / 60.0, true);
        assert!(!surface.anim.borrow().animating());
        assert!(
            surface.anim.borrow().finished.is_empty(),
            "finished animation was not reported"
        );
        assert_eq!(surface.animation_writes.get(), writes + 1);
        assert_eq!(view.state().anim().opacity, Some(1.0));
    }

    #[test]
    fn an_animation_that_changes_a_transform_still_writes_and_syncs() {
        let _guard = detached_views_lock();
        let surface = detached_surface();
        mount_animation(
            &surface,
            AnimationProp::Transform(0),
            0.0,
            timing(1_000.0),
            1,
        );
        let view = mounted_view(&surface);
        let writes = surface.animation_writes.get();
        let syncs = surface.input_syncs.get();
        surface.frame(0.0, 1.0 / 60.0, true);
        surface.frame(1.0 / 60.0, 1.0 / 60.0, true);
        let moved = view.state().anim().transform[0];
        assert!(
            moved.is_some_and(|v| v > 0.0),
            "animation did not move its transform: {moved:?}"
        );
        assert!(surface.animation_writes.get() > writes);
        assert!(surface.input_syncs.get() > syncs);
    }

    #[test]
    fn vsync_gaps_follow_display_timestamps() {
        // The display link fires for refreshes exactly 1/120 s apart, a
        // little after each (0-1 ms), and the frames' ticks cost 0-3 ms:
        // the gaps are the refreshes', whatever the ticks cost.
        let monitor = PerfMonitor::new();
        let period = 1.0 / 120.0;
        let origin = Instant::now();
        let clock_origin = 1000.0;
        let instant = |clock: f64| origin + Duration::from_secs_f64(clock - clock_origin);
        for i in 0..200u32 {
            let now = clock_origin + f64::from(i) * period;
            let clock = now + f64::from(i % 7) * 0.000_15;
            let cost = Duration::from_micros(u64::from(i * 1103 % 3000));
            let entry = instant(clock);
            monitor.record_work(cost, true);
            let at = vsync_at(entry, clock, now, true, entry + cost);
            monitor.vsync(at, Duration::from_secs_f64(period));
        }
        let snapshot = monitor.snapshot();
        let p95 = snapshot.frame_interval.p95.as_secs_f64() * 1000.0;
        assert!((p95 - 8.33).abs() <= 0.05, "gap p95 {p95:.3} ms");
        assert_eq!(snapshot.dropped, 0.0);
        // A frame the link gave without a refresh (a deadline's) is timed
        // when it ran.
        let entry = instant(2000.0);
        let ticked = entry + Duration::from_millis(2);
        assert_eq!(vsync_at(entry, 2000.0, 2000.0, false, ticked), ticked);
    }

    #[test]
    fn a_deadline_left_in_the_past_does_not_spin_its_timer() {
        // A deadline ahead: wait until `late` after it.
        assert!((550..=551).contains(&keeper_wait(10.0, 9.0, 9.5, 0.05)));
        assert!(keeper_runs_frame(10.0, 9.0, 9.0));
        // The display link drew a frame after the deadline came due: the
        // timer leaves it to that frame.
        assert!(!keeper_runs_frame(10.0, 9.0, 10.01));
        // A deadline long past that the last frame did not end (#3392):
        // the timer waits `late` after that frame instead of 0 ms...
        assert!((49..=50).contains(&keeper_wait(5.0, 10.0, 10.001, 0.05)));
        // ...and runs a frame when it fires, if none ran since.
        assert!(keeper_runs_frame(5.0, 10.0, 10.0));
        // Each round then waits again: never a 0 ms loop.
        assert!(keeper_wait(5.0, 10.05, 10.051, 0.05) > 0);
    }

    fn range(rate: Option<f32>, max: f32) -> [f32; 3] {
        let r = frame_rate_range(rate, max);
        [r.minimum, r.maximum, r.preferred]
    }

    #[test]
    fn frame_rate_ranges_ask_for_the_rate_within_the_screens() {
        // Nothing asked for: the screen's highest, at least 80 Hz.
        assert_eq!(range(None, 120.0), [80.0, 120.0, 120.0]);
        assert_eq!(range(None, 60.0), [60.0, 60.0, 60.0]);
        // A rate below the screen's: that rate, not forced up to 80.
        assert_eq!(range(Some(30.0), 120.0), [30.0, 30.0, 30.0]);
        assert_eq!(range(Some(100.0), 120.0), [80.0, 100.0, 100.0]);
        // Above the screen's: the screen's.
        assert_eq!(range(Some(240.0), 120.0), [80.0, 120.0, 120.0]);
        assert_eq!(range(Some(90.0), 60.0), [60.0, 60.0, 60.0]);
        // Every range is one the display link takes.
        for rate in [None, Some(0.5), Some(24.0), Some(48.0), Some(144.0)] {
            for max in [0.0, 30.0, 60.0, 120.0, 144.0] {
                let [minimum, maximum, preferred] = range(rate, max);
                assert!(0.0 < minimum && minimum <= preferred && preferred <= maximum);
            }
        }
    }

    fn idle_view(surface: &Rc<Surface>, id: nsh_core::NodeId, parent: nsh_core::NodeId) {
        surface.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id,
                    kind: ViewKind::View,
                },
                MountItem::Frame {
                    id,
                    frame: Bounds::new(
                        Point::new(Points(0.0), Points(0.0)),
                        nsh_core::Size::new(Points(20.0), Points(20.0)),
                    ),
                },
                MountItem::Insert {
                    parent,
                    child: id,
                    before: None,
                },
            ],
        });
    }

    /// The mount item giving image view `id` a 4 x 4 pixel buffer of
    /// `fill`, obtained through the same component/mount path as apps.
    fn idle_image_item(id: nsh_core::NodeId, fill: u8) -> MountItem {
        use std::cell::RefCell;

        use nsh_core::{
            Core,
            element::{ImageSrc, Root},
            prelude::*,
        };

        thread_local! {
            static SOURCE: RefCell<Option<ImageSrc>> = const { RefCell::new(None) };
        }
        #[component]
        fn IdleImage() -> impl IntoElement {
            image(SOURCE.with_borrow_mut(|source| source.take().unwrap()))
        }
        let pixels: std::sync::Arc<[u8]> = vec![fill; 4 * 4 * 4].into();
        SOURCE.with_borrow_mut(|source| *source = Some(ImageSrc::rgba(4, 4, pixels)));
        let mut core = Core::new(
            crate::text::CoreTextEngine::default(),
            nsh_core::Size::new(Points(100.0), Points(100.0)),
        );
        core.mount_root(&Root::of::<IdleImage>());
        core.commit()
            .unwrap()
            .items
            .into_iter()
            .find_map(|item| match item {
                MountItem::Image {
                    source,
                    resize_mode,
                    options,
                    ..
                } => Some(MountItem::Image {
                    id,
                    source,
                    resize_mode,
                    options,
                }),
                _ => None,
            })
            .unwrap()
    }

    /// A detached surface with an image view that has a source and no
    /// size yet. Its views find the surface by key, as an app's do: an
    /// image that gets its size starts its load through it
    /// ([`Surface::with_key`]).
    fn idle_unsized_image(id: nsh_core::NodeId) -> Rc<Surface> {
        let surface = detached_surface();
        super::SURFACES.with(|s| s.borrow_mut().insert(surface.key, Rc::downgrade(&surface)));
        surface.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id,
                    kind: ViewKind::Image,
                },
                MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child: id,
                    before: None,
                },
                idle_image_item(id, 7),
            ],
        });
        surface
    }

    fn idle_image_view(surface: &Rc<Surface>, id: nsh_core::NodeId) -> crate::view::NshView {
        surface.mounter.borrow().views.get(&id).cloned().unwrap()
    }

    fn idle_size(surface: &Rc<Surface>, id: nsh_core::NodeId) {
        surface.apply(&MountBatch {
            items: vec![MountItem::Frame {
                id,
                frame: Bounds::new(
                    Point::new(Points(0.0), Points(0.0)),
                    nsh_core::Size::new(Points(2.0), Points(2.0)),
                ),
            }],
        });
    }

    /// Display frames until nothing waits for one any longer.
    fn idle_frames(surface: &Rc<Surface>) {
        let start = surface.now();
        for frame in 1..=10 {
            if surface.frame_callbacks.borrow().is_empty() && !surface.defers_batches() {
                return;
            }
            surface.frame(start + f64::from(frame) / 60.0, 1.0 / 60.0, true);
        }
        panic!("something still waits for a frame after ten of them");
    }

    // A surface none of whose windows shows gets no display frames: only
    // what really needs one may hold later batches back.

    #[test]
    fn freeing_deleted_views_does_not_hold_later_batches() {
        let _guard = detached_views_lock();
        let surface = detached_surface();
        idle_view(&surface, 10, nsh_core::ROOT_ID);
        for child in 11..=14 {
            idle_view(&surface, child, 10);
        }
        assert!(!surface.defers_batches());
        let delete = |ids: std::ops::RangeInclusive<nsh_core::NodeId>| MountBatch {
            items: ids.map(|id| MountItem::Delete { id }).collect(),
        };
        let applied = surface.now();
        surface.apply(&delete(11..=12));
        assert_eq!(surface.frame_callbacks.borrow().len(), 1);
        assert!(
            !surface.defers_batches(),
            "nothing reads a deleted view: the next batch need not wait for a display frame"
        );
        // The frame that applied the batch frees nothing: the callback
        // stays. More views deleted meanwhile join it instead of adding one.
        surface.frame(applied, 1.0 / 60.0, true);
        assert_eq!(surface.frame_callbacks.borrow().len(), 1);
        surface.apply(&delete(13..=14));
        assert_eq!(surface.frame_callbacks.borrow().len(), 1);
        assert!(!surface.defers_batches());
        // Later frames free them, and the callback ends.
        idle_frames(&surface);
        assert!(surface.frame_callbacks.borrow().is_empty());
        // The next deletion is counted from zero again.
        surface.apply(&delete(10..=10));
        assert!(!surface.defers_batches());
        idle_frames(&surface);
    }

    #[test]
    fn other_frame_callbacks_still_hold_batches() {
        let _guard = detached_views_lock();
        let surface = detached_surface();
        idle_view(&surface, 10, nsh_core::ROOT_ID);
        // A deleted view waits to be freed, and something else needs frames
        // (a scroll glide, a transition): batches wait as before.
        surface.apply(&MountBatch {
            items: vec![MountItem::Delete { id: 10 }],
        });
        let left = Rc::new(std::cell::Cell::new(3u32));
        let steps = left.clone();
        surface.add_frame_callback(move |_, _| {
            steps.set(steps.get() - 1);
            (steps.get() > 0).into()
        });
        let start = surface.now();
        let mut frame = 0;
        while left.get() > 0 {
            assert!(
                surface.defers_batches(),
                "a callback that draws holds batches"
            );
            frame += 1;
            surface.frame(start + f64::from(frame) / 60.0, 1.0 / 60.0, true);
        }
        idle_frames(&surface);

        // A removal animation holds them until it ends.
        idle_view(&surface, 11, nsh_core::ROOT_ID);
        surface.apply(&MountBatch {
            items: vec![
                MountItem::LayoutAnimation(LayoutAnimation {
                    delete: Some(LayoutTransition::new(LayoutCurve::Linear, 100.0)),
                    ..LayoutAnimation::default()
                }),
                MountItem::Delete { id: 11 },
            ],
        });
        assert!(
            surface.defers_batches(),
            "a disappear animation holds batches"
        );
    }

    #[test]
    fn an_image_holds_batches_only_while_it_waits_for_its_size() {
        let _guard = detached_views_lock();
        let surface = idle_unsized_image(30);
        let view = idle_image_view(&surface, 30);
        assert_eq!(crate::image::load_state(&view), (true, false));
        assert!(
            surface.defers_batches(),
            "it loads at its natural size on the next frame: a wait that still counts"
        );
        // Its source changes while it waits: it still waits, for that one.
        surface.apply(&MountBatch {
            items: vec![idle_image_item(30, 9)],
        });
        assert_eq!(crate::image::load_state(&view), (true, false));
        assert!(surface.defers_batches());
        // It gets its size: the load starts at once, nothing waits for a
        // frame any longer.
        idle_size(&surface, 30);
        assert!(
            !crate::image::load_state(&view).0,
            "it no longer waits to start its load"
        );
        assert!(
            !surface.defers_batches(),
            "the load started: its wait for a frame is over"
        );
    }

    #[test]
    fn an_image_that_gets_no_size_loads_on_the_next_frame() {
        let _guard = detached_views_lock();
        let surface = idle_unsized_image(31);
        let view = idle_image_view(&surface, 31);
        assert!(surface.defers_batches());
        surface.frame(surface.now() + 1.0 / 60.0, 1.0 / 60.0, true);
        assert!(
            !crate::image::load_state(&view).0,
            "the frame came: it loaded at its natural size"
        );
        assert!(!surface.defers_batches());
    }

    #[test]
    fn an_image_whose_filters_change_while_it_waits_loads_on_the_next_frame() {
        let _guard = detached_views_lock();
        let surface = idle_unsized_image(34);
        let view = idle_image_view(&surface, 34);
        // Its filters change before it has a size: it decodes again, which
        // still waits for a size.
        crate::image::filters_changed(&view);
        assert_eq!(crate::image::load_state(&view), (true, false));
        assert!(
            surface.defers_batches(),
            "it still waits for the next frame"
        );
        surface.frame(surface.now() + 1.0 / 60.0, 1.0 / 60.0, true);
        assert!(
            !crate::image::load_state(&view).0,
            "the frame came: it loaded at its natural size, with its filters"
        );
        assert!(!surface.defers_batches());
    }

    #[test]
    fn an_image_deleted_while_it_waits_holds_nothing() {
        let _guard = detached_views_lock();
        let surface = idle_unsized_image(32);
        let view = idle_image_view(&surface, 32);
        assert!(surface.defers_batches());
        surface.apply(&MountBatch {
            items: vec![MountItem::Delete { id: 32 }],
        });
        assert!(
            !surface.defers_batches(),
            "a deleted image no longer waits for a size"
        );
        // Kept alive past its release here: the frames do not load it.
        idle_frames(&surface);
        assert_eq!(crate::image::load_state(&view), (false, false));
    }

    #[test]
    fn image_waits_are_one_a_view_and_end_from_the_last() {
        let _guard = detached_views_lock();
        let surface = idle_unsized_image(35);
        for id in 36..=38 {
            surface.apply(&MountBatch {
                items: vec![
                    MountItem::Create {
                        id,
                        kind: ViewKind::Image,
                    },
                    MountItem::Insert {
                        parent: nsh_core::ROOT_ID,
                        child: id,
                        before: None,
                    },
                    idle_image_item(id, 7),
                ],
            });
        }
        // A source or filters that change while a view waits add no wait.
        surface.apply(&MountBatch {
            items: vec![idle_image_item(36, 9)],
        });
        crate::image::filters_changed(&idle_image_view(&surface, 37));
        assert_eq!(surface.size_waits.borrow().len(), 4);
        // The last two get their sizes: asking drops their waits and stops
        // at the one before them, which still waits.
        idle_size(&surface, 38);
        idle_size(&surface, 37);
        assert!(surface.defers_batches());
        assert_eq!(surface.size_waits.borrow().len(), 2);
        // The first gets its size while the second still waits: its wait
        // stays in the list until the frame, and holds nothing by itself.
        idle_size(&surface, 35);
        assert!(surface.defers_batches());
        assert_eq!(surface.size_waits.borrow().len(), 2);
        idle_size(&surface, 36);
        assert!(!surface.defers_batches());
        assert!(surface.size_waits.borrow().is_empty());
        // A sized view given a new source loads at once and adds no wait.
        surface.apply(&MountBatch {
            items: vec![idle_image_item(38, 11)],
        });
        assert!(surface.size_waits.borrow().is_empty());
        assert!(!surface.defers_batches());
        assert!(!crate::image::load_state(&idle_image_view(&surface, 38)).0);
    }

    #[test]
    fn an_image_a_frame_callback_makes_wait_loads_on_the_next_frame() {
        let _guard = detached_views_lock();
        let surface = idle_unsized_image(40);
        let view = idle_image_view(&surface, 40);
        let start = surface.now();
        surface.frame(start + 1.0 / 60.0, 1.0 / 60.0, true);
        assert!(!crate::image::load_state(&view).0);
        // A callback of the second frame gives it another source: still
        // without a size, it waits again.
        let MountItem::Image {
            source,
            resize_mode,
            options,
            ..
        } = idle_image_item(40, 9)
        else {
            unreachable!()
        };
        let image = view.clone();
        surface.add_frame_callback(move |surface, _| {
            crate::image::set(surface, &image, source.as_ref(), resize_mode, &options);
            false.into()
        });
        surface.frame(start + 2.0 / 60.0, 1.0 / 60.0, true);
        assert!(
            crate::image::load_state(&view).0,
            "the frame whose callback made it wait does not load it"
        );
        assert!(surface.defers_batches());
        surface.frame(start + 3.0 / 60.0, 1.0 / 60.0, true);
        assert!(!crate::image::load_state(&view).0, "the next frame does");
    }

    #[test]
    fn an_image_waiting_for_its_size_keeps_the_frame_rate_uncapped() {
        let _guard = detached_views_lock();
        let surface = idle_unsized_image(41);
        let view = idle_image_view(&surface, 41);
        let start = surface.now();
        surface.add_frame_callback(|surface, _| {
            surface.cap_frame(30.0);
            true.into()
        });
        // The first frame loads the image: only the capped callback is left.
        surface.frame(start + 1.0 / 60.0, 1.0 / 60.0, true);
        assert_eq!(surface.frame_rate(), Some(30.0));
        let MountItem::Image {
            source,
            resize_mode,
            options,
            ..
        } = idle_image_item(41, 9)
        else {
            unreachable!()
        };
        crate::image::set(&surface, &view, source.as_ref(), resize_mode, &options);
        assert!(crate::image::load_state(&view).0);
        assert_eq!(surface.frame_rate(), None, "it waits for a frame");
        surface.frame(start + 2.0 / 60.0, 1.0 / 60.0, true);
        assert!(!crate::image::load_state(&view).0);
        assert_eq!(surface.frame_rate(), Some(30.0), "its wait ended");
    }

    #[test]
    fn stopping_leaves_nothing_waiting() {
        let _guard = detached_views_lock();
        let surface = idle_unsized_image(33);
        idle_view(&surface, 10, nsh_core::ROOT_ID);
        surface.apply(&MountBatch {
            items: vec![MountItem::Delete { id: 10 }],
        });
        surface.add_frame_callback(|_, _| true.into());
        assert!(surface.defers_batches());
        surface.stop();
        assert!(surface.frame_callbacks.borrow().is_empty());
        assert!(
            !surface.defers_batches(),
            "nothing of the stopped app waits"
        );
        // What comes after a stop is counted from zero: a callback that
        // draws holds batches again.
        surface.add_frame_callback(|_, _| false.into());
        assert!(surface.defers_batches());
        idle_frames(&surface);
    }
}
